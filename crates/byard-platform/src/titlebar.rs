//! Where the platform's window buttons are (RFC-0073 §1), as pure functions.
//!
//! The host measures the real window (the traffic lights' frames on macOS,
//! the caption's width on Windows) and these say what that means for
//! `window.safe_insets`: nothing when the title bar is the platform's, nothing
//! in full screen, and the buttons' area when the content is under them. No
//! window, so every platform's rule is tested on every platform.

use byard_core::{SafeInsets, Titlebar};

/// The traffic lights' trailing edge plus the platform's margin, on macOS.
///
/// `traffic_lights_right` is the right edge of the rightmost button in window
/// points; the margin is the gap `AppKit` leaves between them and content.
#[must_use]
pub(crate) fn macos_insets(
    titlebar: Titlebar,
    fullscreen: bool,
    traffic_lights_right: f64,
) -> SafeInsets {
    if titlebar != Titlebar::Hidden || fullscreen || traffic_lights_right <= 0.0 {
        return SafeInsets::ZERO;
    }
    #[allow(clippy::cast_possible_truncation)]
    SafeInsets {
        left: (traffic_lights_right + MACOS_MARGIN) as f32,
        ..SafeInsets::ZERO
    }
}

/// The caption buttons' width, on Windows, where they stay native and sit at
/// the top right.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only the Windows window chrome calls it")
)]
#[must_use]
pub(crate) fn windows_insets(
    titlebar: Titlebar,
    fullscreen: bool,
    caption_width: f32,
) -> SafeInsets {
    if titlebar != Titlebar::Hidden || fullscreen {
        return SafeInsets::ZERO;
    }
    SafeInsets {
        right: caption_width,
        ..SafeInsets::ZERO
    }
}

/// The margin between the macOS traffic lights and content, logical pixels.
const MACOS_MARGIN: f64 = 8.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC-0073 §1: the inset is the buttons' area only when the content is
    /// under the title bar, and nothing at all in full screen.
    #[test]
    fn the_inset_is_nothing_until_the_title_bar_is_hidden_and_never_in_fullscreen() {
        assert_eq!(
            macos_insets(Titlebar::Visible, false, 52.0),
            SafeInsets::ZERO
        );
        assert_eq!(macos_insets(Titlebar::Hidden, true, 52.0), SafeInsets::ZERO);
        let hidden = macos_insets(Titlebar::Hidden, false, 52.0);
        assert_eq!(hidden.left, 60.0);
        assert_eq!(hidden.right, 0.0);
    }

    #[test]
    fn windows_reserves_the_caption_buttons_on_the_right() {
        assert_eq!(
            windows_insets(Titlebar::Visible, false, 138.0),
            SafeInsets::ZERO
        );
        assert_eq!(
            windows_insets(Titlebar::Hidden, true, 138.0),
            SafeInsets::ZERO
        );
        let hidden = windows_insets(Titlebar::Hidden, false, 138.0);
        assert_eq!(hidden.right, 138.0);
        assert_eq!(hidden.left, 0.0);
    }
}
