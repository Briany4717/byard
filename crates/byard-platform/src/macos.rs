//! macOS window chrome (RFC-0073 §1): the traffic lights over a full-size
//! content view, their offset, and the safe inset they leave for the app's
//! content.
//!
//! The window itself comes from winit. `AppKit` is reached through the `NSView`
//! winit hands out in its raw window handle, and only the few calls winit does
//! not expose live here: repositioning the standard buttons and reading their
//! frames. Everything else is winit's macOS attribute and window extensions.

#![allow(unsafe_code)]

use byard_core::{SafeInsets, SurfaceSpec, Titlebar};
use objc2_app_kit::{NSView, NSWindow, NSWindowButton, NSWindowStyleMask, NSWindowTitleVisibility};
use winit::platform::macos::WindowAttributesExtMacOS;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes};

/// The gap between the traffic lights' trailing edge and app content, logical
/// pixels. The platform's own margin around them is about this wide.
const TRAFFIC_LIGHT_MARGIN: f64 = 8.0;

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

/// What a macOS window's chrome is: the title bar style and the traffic
/// lights' offset, as requested and as applied.
#[derive(Debug, Default)]
pub(crate) struct Chrome {
    titlebar: Titlebar,
    applied_offset: (f32, f32),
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
        let offset = spec.titlebar_buttons_offset;
        let applied = self.applied_offset;
        let changed = self.titlebar != titlebar;
        let moved = offset != applied;
        if !changed && !moved {
            return;
        }
        self.titlebar = titlebar;
        self.applied_offset = offset;
        let _ = with_ns_window(window, |ns| {
            if changed {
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
            }
            if moved {
                move_buttons(ns, (offset.0 - applied.0, offset.1 - applied.1));
            }
        });
    }

    /// Where the traffic lights are over the window's content, in logical
    /// pixels. All zero when the title bar is the platform's, and in full
    /// screen, where the buttons are gone.
    pub(crate) fn insets(&self, window: &Window) -> SafeInsets {
        if self.titlebar != Titlebar::Hidden || window.fullscreen().is_some() {
            return SafeInsets::ZERO;
        }
        with_ns_window(window, traffic_light_inset).map_or(SafeInsets::ZERO, insets_from_left)
    }
}

/// The safe insets of a window whose traffic lights end at `left`, before the
/// platform margin: the pure part of [`Chrome::insets`], testable without a
/// window. The other edges are nothing on macOS.
#[must_use]
pub(crate) fn insets_from_left(left: f64) -> SafeInsets {
    #[allow(clippy::cast_possible_truncation)]
    SafeInsets {
        left: (left + TRAFFIC_LIGHT_MARGIN) as f32,
        ..SafeInsets::ZERO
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_safe_inset_is_the_traffic_lights_plus_the_margin() {
        let insets = insets_from_left(52.0);
        assert_eq!(insets.left, 60.0);
        assert_eq!(insets.top, 0.0);
        assert_eq!(insets.right, 0.0);
        assert_eq!(insets.bottom, 0.0);
    }
}
