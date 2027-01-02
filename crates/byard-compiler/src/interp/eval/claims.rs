//! What the program takes of the input it shares with its host (RFC-0082 §6).
//!
//! A window's keys and wheel are all the program's. A page's are not: the
//! browser has shortcuts of its own, a canvas may be one part of a longer page
//! that scrolls, and Tab has to be able to leave it. So the host asks, and
//! leaves to the browser what the program had no use for.

use crate::interp::events::EventKind;

use super::Interpreter;

/// Logical pixels a `ScrollView` scrolls per wheel line (RFC-0005).
pub(super) const WHEEL_LINE_PX: f32 = 40.0;

impl Interpreter {
    /// Whether the last key pressed was used: the focused element edits with
    /// it or handles it, it moved focus, closed something, or ran a shortcut.
    ///
    /// A chord only told to a `key_down` handler counts as not used. The
    /// handler is told of every key and cannot say which one it wanted; a
    /// `shortcut` says exactly that.
    #[must_use]
    pub fn took_key(&self) -> bool {
        self.shortcut_ran || self.router.took_key()
    }

    /// Whether Tab, or Shift+Tab with `reverse`, has nowhere left to go but
    /// round to the other end, which is where a page's focus moves on past
    /// the program.
    #[must_use]
    pub fn tab_leaves(&self, reverse: bool) -> bool {
        self.router.tab_goes_round(reverse)
    }

    /// Whether anything has the focus.
    #[must_use]
    pub fn has_focus(&self) -> bool {
        self.router.focused().is_some()
    }

    /// Takes the focus from whatever has it, as when a page's focus went past
    /// the program: coming back starts from the end it is entered by.
    pub fn release_focus(&mut self) {
        self.router.move_focus(&mut self.ctx, None, false);
        self.settle_blink();
    }

    /// Whether a wheel at `at` would do something here: scroll what is under
    /// it by `delta`, in lines, or in pixels when `precise`, or reach a
    /// handler or a native view.
    #[must_use]
    pub fn takes_wheel(&self, at: (f32, f32), delta: (f32, f32), precise: bool) -> bool {
        let within = |r: &crate::interp::intrinsics::Rect, at: (f32, f32)| {
            at.0 >= r.x && at.0 < r.x + r.w && at.1 >= r.y && at.1 < r.y + r.h
        };
        let holds = |r: &crate::interp::intrinsics::Rect| within(r, at);
        let step = if precise { 1.0 } else { WHEEL_LINE_PX };
        self.scroll_targets.iter().enumerate().any(|(i, t)| {
            self.target_holds(i, at) && self.can_nudge(t, delta.0 * step, delta.1 * step)
        }) || self.wheel_code.iter().any(|(rect, _)| holds(rect))
            || self.wheel_fields.iter().any(|(rect, _)| holds(rect))
            || [EventKind::Wheel, EventKind::Scroll, EventKind::Swipe]
                .into_iter()
                .any(|kind| self.router.listens(at, kind))
            || self
                .native_targets
                .iter()
                .any(|t| within(&t.rect, crate::interp::events::local_point(t.frame, at)))
    }

    /// Whether anything at `at` listens to a pinch.
    #[must_use]
    pub fn takes_pinch(&self, at: (f32, f32)) -> bool {
        self.router.listens(at, EventKind::Pinch)
    }
}
