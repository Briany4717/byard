//! Pointer cursor tracking and translation to `winit` (RFC-0073 §4).
//!
//! Each open window keeps a [`CursorTracker`] alongside it. After each redraw
//! the host reads [`PlatformHost::cursor`](byard_core::PlatformHost::cursor)
//! and passes it to [`CursorTracker::sync`], which calls the underlying window
//! only when the resolved cursor actually changed. Moving the pointer within
//! one element therefore makes zero platform calls.

use byard_core::CursorIcon;
use winit::window::{Cursor, CursorIcon as WinitCursor, Window};

/// Platform sink that applies cursor changes to a concrete window (RFC-0073 §4).
///
/// Split out as a trait so tests can count platform calls through the host
/// seam without opening an OS window.
pub trait CursorSink {
    /// Sets the window's visible pointer cursor icon.
    fn set_icon(&mut self, icon: CursorIcon);

    /// Shows or hides the window's pointer cursor.
    fn set_visible(&mut self, visible: bool);
}

/// Applies cursor changes to a real `winit` [`Window`].
pub(crate) struct WinitWindowSink<'a>(pub(crate) &'a Window);

impl CursorSink for WinitWindowSink<'_> {
    fn set_icon(&mut self, icon: CursorIcon) {
        if let Some(winit_icon) = to_winit_cursor(icon) {
            self.0.set_cursor(Cursor::Icon(winit_icon));
        }
    }

    fn set_visible(&mut self, visible: bool) {
        self.0.set_cursor_visible(visible);
    }
}

/// Deduplicates cursor updates for one surface so the platform is called only
/// when the resolved cursor changes (RFC-0073 §4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CursorTracker {
    current: CursorIcon,
}

impl CursorTracker {
    /// Creates a tracker initialized to [`CursorIcon::Default`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            current: CursorIcon::Default,
        }
    }

    /// The cursor last applied to the window.
    #[must_use]
    pub const fn current(self) -> CursorIcon {
        self.current
    }

    /// Applies `want` to `sink` only if it differs from [`current`](Self::current).
    ///
    /// Returns `true` when a platform call was issued.
    pub fn sync(&mut self, want: CursorIcon, sink: &mut impl CursorSink) -> bool {
        if want == self.current {
            return false;
        }
        match (self.current, want) {
            (_, CursorIcon::None) => {
                sink.set_visible(false);
            }
            (CursorIcon::None, icon) => {
                sink.set_icon(icon);
                sink.set_visible(true);
            }
            (_, icon) => {
                sink.set_icon(icon);
            }
        }
        self.current = want;
        true
    }
}

/// Maps a [`CursorIcon`] to `winit`'s cursor icon, or `None` for
/// [`CursorIcon::None`] (which hides the cursor via `set_cursor_visible(false)`).
#[must_use]
pub(crate) const fn to_winit_cursor(icon: CursorIcon) -> Option<WinitCursor> {
    match icon {
        CursorIcon::Default => Some(WinitCursor::Default),
        CursorIcon::Pointer => Some(WinitCursor::Pointer),
        CursorIcon::Text => Some(WinitCursor::Text),
        CursorIcon::VerticalText => Some(WinitCursor::VerticalText),
        CursorIcon::Crosshair => Some(WinitCursor::Crosshair),
        CursorIcon::Move => Some(WinitCursor::Move),
        CursorIcon::Grab => Some(WinitCursor::Grab),
        CursorIcon::Grabbing => Some(WinitCursor::Grabbing),
        CursorIcon::NotAllowed => Some(WinitCursor::NotAllowed),
        CursorIcon::Wait => Some(WinitCursor::Wait),
        CursorIcon::Progress => Some(WinitCursor::Progress),
        CursorIcon::Help => Some(WinitCursor::Help),
        CursorIcon::Copy => Some(WinitCursor::Copy),
        CursorIcon::Alias => Some(WinitCursor::Alias),
        CursorIcon::ZoomIn => Some(WinitCursor::ZoomIn),
        CursorIcon::ZoomOut => Some(WinitCursor::ZoomOut),
        CursorIcon::ResizeN => Some(WinitCursor::NResize),
        CursorIcon::ResizeS => Some(WinitCursor::SResize),
        CursorIcon::ResizeE => Some(WinitCursor::EResize),
        CursorIcon::ResizeW => Some(WinitCursor::WResize),
        CursorIcon::ResizeNe => Some(WinitCursor::NeResize),
        CursorIcon::ResizeNw => Some(WinitCursor::NwResize),
        CursorIcon::ResizeSe => Some(WinitCursor::SeResize),
        CursorIcon::ResizeSw => Some(WinitCursor::SwResize),
        CursorIcon::ResizeEw => Some(WinitCursor::EwResize),
        CursorIcon::ResizeNs => Some(WinitCursor::NsResize),
        CursorIcon::ResizeNesw => Some(WinitCursor::NeswResize),
        CursorIcon::ResizeNwse => Some(WinitCursor::NwseResize),
        CursorIcon::ResizeCol => Some(WinitCursor::ColResize),
        CursorIcon::ResizeRow => Some(WinitCursor::RowResize),
        CursorIcon::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct CountingSink {
        icons: Vec<CursorIcon>,
        visibilities: Vec<bool>,
    }

    impl CursorSink for CountingSink {
        fn set_icon(&mut self, icon: CursorIcon) {
            self.icons.push(icon);
        }

        fn set_visible(&mut self, visible: bool) {
            self.visibilities.push(visible);
        }
    }

    #[test]
    fn unchanged_cursor_makes_no_platform_call() {
        let mut tracker = CursorTracker::new();
        let mut sink = CountingSink::default();

        assert!(!tracker.sync(CursorIcon::Default, &mut sink));
        assert_eq!(sink.icons, Vec::new());
        assert_eq!(sink.visibilities, Vec::<bool>::new());

        assert!(tracker.sync(CursorIcon::Pointer, &mut sink));
        assert!(!tracker.sync(CursorIcon::Pointer, &mut sink));
        assert!(!tracker.sync(CursorIcon::Pointer, &mut sink));
        assert_eq!(sink.icons, vec![CursorIcon::Pointer]);
        assert_eq!(sink.visibilities, Vec::<bool>::new());
    }

    #[test]
    fn none_hides_and_restores_visibility_on_leave() {
        let mut tracker = CursorTracker::new();
        let mut sink = CountingSink::default();

        assert!(tracker.sync(CursorIcon::None, &mut sink));
        assert!(!tracker.sync(CursorIcon::None, &mut sink));
        assert_eq!(sink.icons, Vec::new());
        assert_eq!(sink.visibilities, vec![false]);

        assert!(tracker.sync(CursorIcon::Text, &mut sink));
        assert_eq!(sink.icons, vec![CursorIcon::Text]);
        assert_eq!(sink.visibilities, vec![false, true]);
    }

    #[test]
    fn every_visible_keyword_maps_to_a_winit_cursor() {
        for &kw in &CursorIcon::KEYWORDS {
            let icon = CursorIcon::from_keyword(kw).expect("keyword must parse");
            if icon == CursorIcon::None {
                assert!(to_winit_cursor(icon).is_none());
            } else {
                assert!(to_winit_cursor(icon).is_some(), "missing mapping for {kw}");
            }
        }
    }
}
