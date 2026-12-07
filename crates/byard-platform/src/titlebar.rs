//! Where the platform's window buttons are (RFC-0073 §1), as pure functions.
//!
//! The host measures the real window (the traffic lights' frames on macOS,
//! the caption's width on Windows) and these say what that means for
//! `window.safe_insets`: nothing when the title bar is the platform's, nothing
//! in full screen, and the buttons' area when the content is under them. No
//! window, so every platform's rule is tested on every platform.

use std::time::{Duration, Instant};

use byard_core::{SafeInsets, Titlebar};

/// How close two presses on a drag region must be to count as a double press
/// on Linux, where the window manager does not handle client-side title bar
/// double clicks for us.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "only the Linux drag handler uses this interval")
)]
pub(crate) const LINUX_DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(300);

/// Maximum logical-pixel drift between two presses of a double click on a
/// drag region.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux")),
    allow(dead_code, reason = "only macOS and Linux track double presses here")
)]
const DOUBLE_CLICK_SLOP: f32 = 5.0;

/// Records a press on a drag region and reports whether it completes a double
/// press within `interval` and [`DOUBLE_CLICK_SLOP`] of the previous one.
///
/// Clears the stored press when a double press fires so a third press starts a
/// fresh pair rather than toggling again.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux")),
    allow(dead_code, reason = "only macOS and Linux track double presses here")
)]
pub(crate) fn record_drag_press(
    last: &mut Option<(Instant, (f32, f32))>,
    now: Instant,
    pos: (f32, f32),
    interval: Duration,
) -> bool {
    let double = last.is_some_and(|(at, (px, py))| {
        now.saturating_duration_since(at) <= interval
            && (pos.0 - px).abs() < DOUBLE_CLICK_SLOP
            && (pos.1 - py).abs() < DOUBLE_CLICK_SLOP
    });
    *last = if double { None } else { Some((now, pos)) };
    double
}

/// The traffic lights' trailing edge plus the platform's margin, on macOS.
///
/// `traffic_lights_right` is the right edge of the rightmost button in window
/// points; the margin is the gap `AppKit` leaves between them and content.
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "only the macOS window chrome calls it")
)]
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
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "only macos_insets uses this margin")
)]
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

    #[test]
    fn double_drag_press_requires_proximity_in_time_and_space_and_resets() {
        let interval = Duration::from_millis(300);
        let t0 = Instant::now();
        let mut last = None;

        // First press starts the pair.
        assert!(!record_drag_press(&mut last, t0, (10.0, 10.0), interval));
        // Second press within interval and slop completes it and resets.
        assert!(record_drag_press(
            &mut last,
            t0 + Duration::from_millis(150),
            (12.0, 11.0),
            interval,
        ));
        // Third press starts a new pair rather than firing again.
        assert!(!record_drag_press(
            &mut last,
            t0 + Duration::from_millis(220),
            (12.0, 11.0),
            interval,
        ));
        // Too slow: does not complete.
        assert!(!record_drag_press(
            &mut last,
            t0 + Duration::from_millis(600),
            (12.0, 11.0),
            interval,
        ));
        // Too far: does not complete.
        assert!(!record_drag_press(
            &mut last,
            t0 + Duration::from_millis(650),
            (30.0, 11.0),
            interval,
        ));
    }
}
