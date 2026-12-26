//! macOS window chrome (RFC-0073 §1): the traffic lights over a full-size
//! content view, their offset, and the safe inset they leave for the app's
//! content.
//!
//! The window itself comes from winit. `AppKit` is reached through the `NSView`
//! winit hands out in its raw window handle, and only the few calls winit does
//! not expose live here: repositioning the standard buttons and reading their
//! frames. Everything else is winit's macOS attribute and window extensions.

#![allow(unsafe_code)]

use std::time::Duration;

use byard_core::{SafeInsets, SurfaceSpec, Titlebar};
use objc2_app_kit_winit::{
    NSEvent, NSView, NSWindow, NSWindowButton, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation_winit::{NSUserDefaults, ns_string};
use winit::platform::macos::WindowAttributesExtMacOS;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes};

use crate::titlebar::macos_insets;

/// Applies the title bar style to a window being made. Winit's macOS
/// attributes are the only way to set the three flags before the window
/// exists; later changes go through [`Chrome::apply`].
pub(crate) fn apply_attributes(attrs: WindowAttributes, spec: &SurfaceSpec) -> WindowAttributes {
    if spec.titlebar == Titlebar::Hidden {
        attrs
            .with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true)
    } else {
        attrs
    }
}

/// Shows `picture`, a PNG or a JPEG, as the app's icon in the Dock, for an app that
/// runs outside a bundle: `cargo run` and `byard dev`. One in a bundle has the bundle's.
pub(crate) fn show_in_dock(picture: &[u8]) {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{NSBundle, NSData};

    if NSBundle::mainBundle().bundleIdentifier().is_some() {
        return;
    }
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let Some(png) = icon_png(picture) else {
        return;
    };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png)) else {
        return;
    };
    // SAFETY: the image is a whole one, and the application keeps it.
    unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
}

/// `picture` as a PNG of the shape macOS gives every icon, or nothing when it
/// is no picture.
fn icon_png(picture: &[u8]) -> Option<Vec<u8>> {
    /// As large as the Dock shows one, on a Retina screen.
    const LARGEST: u32 = 256;
    let picture = image::load_from_memory(picture)
        .map_err(|e| eprintln!("  the app's icon was not used: {e}"))
        .ok()?
        .into_rgba8();
    let mut png = std::io::Cursor::new(Vec::new());
    crate::icon::MacIcon::new(picture)
        .at(LARGEST)
        .write_to(&mut png, image::ImageFormat::Png)
        .ok()?;
    Some(png.into_inner())
}

/// What a macOS window's chrome is: the title bar style and where the traffic
/// lights go.
#[derive(Debug, Default)]
pub(crate) struct Chrome {
    titlebar: Titlebar,
    buttons: Buttons,
}

/// Where the traffic lights go, and where they were left.
#[derive(Debug, Default)]
struct Buttons {
    /// How far from the place `AppKit` has for them they are asked to be.
    offset: (f32, f32),
    /// The offset they were last moved to, and the first one's origin then.
    /// `None` until they are moved.
    left: Option<((f32, f32), (f64, f64))>,
}

impl Buttons {
    /// How far they have to go when the first of them is at `now`. `AppKit` puts
    /// them back in its own place whenever it lays the title bar out, so where
    /// they were moved to counts only while they are still there.
    fn delta(&self, now: (f64, f64)) -> (f32, f32) {
        let (x, y) = match self.left {
            Some((offset, at)) if at == now => offset,
            _ => (0.0, 0.0),
        };
        (self.offset.0 - x, self.offset.1 - y)
    }
}

impl Chrome {
    /// A window with the platform's title bar, in its place.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Applies `spec`'s title bar style and button offset to `window`. Called
    /// when the window is made and whenever the spec changes.
    pub(crate) fn apply(&mut self, window: &Window, spec: &SurfaceSpec) {
        let titlebar = spec.titlebar;
        self.titlebar = titlebar;
        self.buttons.offset = spec.titlebar_buttons_offset;
        let _ = with_ns_window(window, |ns| {
            let hidden = titlebar == Titlebar::Hidden;
            ns.setTitlebarAppearsTransparent(hidden);
            ns.setTitleVisibility(if hidden {
                NSWindowTitleVisibility::NSWindowTitleHidden
            } else {
                NSWindowTitleVisibility::NSWindowTitleVisible
            });
            let mut mask = ns.styleMask();
            mask.set(NSWindowStyleMask::FullSizeContentView, hidden);
            ns.setStyleMask(mask);
        });
        self.keep_buttons(window);
    }

    /// Moves the traffic lights to their place if they are not in it. `AppKit` lays
    /// its title bar out again when the window's title, size or screen changes,
    /// and puts them back in its own.
    pub(crate) fn keep_buttons(&mut self, window: &Window) {
        let buttons = &mut self.buttons;
        if buttons.offset == (0.0, 0.0) && buttons.left.is_none() {
            return;
        }
        let _ = with_ns_window(window, |ns| {
            let first = ns.standardWindowButton(NSWindowButton::NSWindowCloseButton)?;
            let origin = || {
                let origin = first.frame().origin;
                (origin.x, origin.y)
            };
            let delta = buttons.delta(origin());
            if delta != (0.0, 0.0) {
                move_buttons(ns, delta);
                buttons.left = Some((buttons.offset, origin()));
            }
            Some(())
        });
    }

    /// Where the traffic lights are over the window's content, in logical
    /// pixels. All zero when the title bar is the platform's, and in full
    /// screen, where the buttons are gone.
    pub(crate) fn insets(&self, window: &Window) -> SafeInsets {
        let fullscreen = window.fullscreen().is_some();
        with_ns_window(window, traffic_light_inset).map_or(SafeInsets::ZERO, |right| {
            macos_insets(self.titlebar, fullscreen, right)
        })
    }
}

/// The traffic lights' trailing edge in window points.
fn traffic_light_inset(ns: &NSWindow) -> f64 {
    let mut right: f64 = 0.0;
    for button in [
        NSWindowButton::NSWindowCloseButton,
        NSWindowButton::NSWindowMiniaturizeButton,
        NSWindowButton::NSWindowZoomButton,
    ] {
        if let Some(button) = ns.standardWindowButton(button) {
            let frame = button.frame();
            right = right.max(frame.origin.x + frame.size.width);
        }
    }
    right
}

/// Moves the three traffic lights by `delta`, in points, `y` positive
/// downwards as a byld offset reads.
fn move_buttons(ns: &NSWindow, delta: (f32, f32)) {
    for button in [
        NSWindowButton::NSWindowCloseButton,
        NSWindowButton::NSWindowMiniaturizeButton,
        NSWindowButton::NSWindowZoomButton,
    ] {
        let Some(button) = ns.standardWindowButton(button) else {
            continue;
        };
        let mut frame = button.frame();
        frame.origin.x += f64::from(delta.0);
        frame.origin.y -= f64::from(delta.1);
        // SAFETY: `button` is a live AppKit button of this window, and the
        // caller is on the main thread inside the winit event loop, where
        // AppKit objects may be touched.
        unsafe { button.setFrameOrigin(frame.origin) };
    }
}

/// Calls `f` with the `NSWindow` behind `window`.
fn with_ns_window<R>(window: &Window, f: impl FnOnce(&NSWindow) -> R) -> Option<R> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    // SAFETY: winit guarantees the handle names its live `NSView` for as long
    // as the window is alive, and this call borrows `window` for exactly that
    // long. `f` runs on the thread that owns the window, the event loop's.
    let view = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    let ns = view.window()?;
    Some(f(&ns))
}

/// What a double click on a title bar does on macOS, from
/// `AppleActionOnDoubleClick` in `NSUserDefaults`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DoubleClickAction {
    /// `"Maximize"` or unset (the macOS default).
    Zoom,
    /// `"Minimize"`.
    Minimize,
    /// `"None"`.
    Nothing,
}

/// Maps the `AppleActionOnDoubleClick` default value to the action to perform.
fn double_click_action(setting: Option<&str>) -> DoubleClickAction {
    match setting {
        Some("Minimize") => DoubleClickAction::Minimize,
        Some("None") => DoubleClickAction::Nothing,
        _ => DoubleClickAction::Zoom,
    }
}

/// The system double-click interval on macOS, from `NSEvent`.
pub(crate) fn double_click_interval() -> Duration {
    // SAFETY: `doubleClickInterval` reads a static AppKit/CoreGraphics
    // user-defaults metric and has no preconditions.
    let secs = unsafe { NSEvent::doubleClickInterval() };
    if secs.is_finite() && secs > 0.0 {
        Duration::from_secs_f64(secs)
    } else {
        Duration::from_millis(500)
    }
}

/// Runs the user's `AppleActionOnDoubleClick` action (zoom or minimise) on
/// `window` when a drag region is double-clicked (RFC-0073 §1).
pub(crate) fn perform_double_click_action(window: &Window) {
    // SAFETY: `standardUserDefaults` and `stringForKey` are thread-safe Cocoa
    // getters on a static `NSString` key.
    let setting = unsafe {
        NSUserDefaults::standardUserDefaults().stringForKey(ns_string!("AppleActionOnDoubleClick"))
    };
    let action = double_click_action(
        setting
            .as_deref()
            .map(objc2_foundation_winit::NSString::to_string)
            .as_deref(),
    );
    let _ = with_ns_window(window, |ns| match action {
        // SAFETY: `ns` is a live `NSWindow` and we are on the main thread
        // inside the winit event loop.
        DoubleClickAction::Zoom => unsafe { ns.performZoom(None) },
        // SAFETY: same as above.
        DoubleClickAction::Minimize => unsafe { ns.performMiniaturize(None) },
        DoubleClickAction::Nothing => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_action_on_double_click_maps_to_zoom_minimise_or_nothing() {
        assert_eq!(double_click_action(None), DoubleClickAction::Zoom);
        assert_eq!(
            double_click_action(Some("Maximize")),
            DoubleClickAction::Zoom
        );
        assert_eq!(
            double_click_action(Some("Minimize")),
            DoubleClickAction::Minimize
        );
        assert_eq!(
            double_click_action(Some("None")),
            DoubleClickAction::Nothing
        );
    }

    /// The buttons are moved from where they are: from the place `AppKit` puts
    /// them back in, or from where they were left.
    #[test]
    fn the_buttons_go_the_way_that_is_left() {
        let mut buttons = Buttons {
            offset: (6.0, 10.0),
            left: None,
        };
        assert_eq!(buttons.delta((8.0, 6.0)), (6.0, 10.0));
        buttons.left = Some(((6.0, 10.0), (14.0, -4.0)));
        assert_eq!(buttons.delta((14.0, -4.0)), (0.0, 0.0));
        assert_eq!(buttons.delta((8.0, 6.0)), (6.0, 10.0));
        buttons.offset = (0.0, 0.0);
        assert_eq!(buttons.delta((14.0, -4.0)), (-6.0, -10.0));
    }

    #[test]
    fn system_double_click_interval_is_positive() {
        let interval = double_click_interval();
        assert!(interval > Duration::ZERO);
        assert!(interval <= Duration::from_secs(5));
    }
}
