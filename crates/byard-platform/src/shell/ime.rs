//! Input-method support (`zwp_text_input_v3`) for the Wayland shell backend.
//!
//! A compositor that advertises `zwp_text_input_manager_v3` delivers preedit
//! and committed text to the focused surface's [`TextInput`], and receives
//! `enable`, `disable`, and `set_cursor_rectangle` in return so the candidate
//! window sits at the focused field or native view's caret.

use byard_core::frame::Rect;
use byard_core::{ImeEvent, SurfaceId};
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::ZwpTextInputV3;

/// What `sync` asks the Wayland `zwp_text_input_v3` object to send before
/// `commit`.
#[derive(Debug, PartialEq, Eq)]
enum SyncOp {
    None,
    Enable((i32, i32, i32, i32)),
    Move((i32, i32, i32, i32)),
    Disable,
}

/// Per-seat `zwp_text_input_v3` state and double-buffered IME events.
pub(crate) struct TextInput {
    pub(crate) proxy: ZwpTextInputV3,
    pub(crate) focus: Option<SurfaceId>,
    last_caret: Option<Rect>,
    pending_preedit: Option<(String, Option<(usize, usize)>)>,
    pending_commit: Option<String>,
    in_preedit: bool,
}

impl TextInput {
    pub(crate) fn new(proxy: ZwpTextInputV3) -> Self {
        Self {
            proxy,
            focus: None,
            last_caret: None,
            pending_preedit: None,
            pending_commit: None,
            in_preedit: false,
        }
    }

    /// The compositor entered `surface` with this seat's text input.
    pub(crate) fn enter(&mut self, surface: Option<SurfaceId>) -> Option<SurfaceId> {
        self.focus = surface;
        self.last_caret = None;
        self.pending_preedit = None;
        self.pending_commit = None;
        self.in_preedit = false;
        surface
    }

    /// The compositor left a surface; returns its id when it was the focused
    /// one and disables the text input if it had been enabled.
    pub(crate) fn leave(&mut self, surface: Option<SurfaceId>) -> Option<SurfaceId> {
        let id = self.focus?;
        if surface.is_some() && surface != Some(id) {
            return None;
        }
        self.focus = None;
        self.pending_preedit = None;
        self.pending_commit = None;
        self.in_preedit = false;
        if self.last_caret.take().is_some() {
            self.proxy.disable();
            self.proxy.commit();
        }
        Some(id)
    }

    /// The focused surface was destroyed before `leave` arrived.
    pub(crate) fn surface_gone(&mut self, id: SurfaceId) {
        if self.focus == Some(id) {
            self.focus = None;
            self.last_caret = None;
            self.pending_preedit = None;
            self.pending_commit = None;
            self.in_preedit = false;
        }
    }

    /// Buffers a `preedit_string` event until `done`.
    pub(crate) fn preedit(&mut self, text: Option<&str>, cursor_begin: i32, cursor_end: i32) {
        self.pending_preedit = Some(parse_preedit(text, cursor_begin, cursor_end));
    }

    /// Buffers a `commit_string` event until `done`.
    pub(crate) fn commit(&mut self, text: Option<String>) {
        self.pending_commit = text;
    }

    /// Flushes the double-buffered `commit_string` and `preedit_string` on
    /// `done` into the engine's [`ImeEvent`]s.
    pub(crate) fn done(&mut self) -> Vec<ImeEvent> {
        let commit = self.pending_commit.take().filter(|s| !s.is_empty());
        let preedit = self.pending_preedit.take();
        let mut events = Vec::new();
        if let Some(text) = commit {
            self.in_preedit = false;
            events.push(ImeEvent::Commit(text));
        }
        if let Some((text, cursor)) = preedit {
            self.in_preedit = !text.is_empty();
            events.push(ImeEvent::Preedit { text, cursor });
        } else if self.in_preedit {
            self.in_preedit = false;
            events.push(ImeEvent::Preedit {
                text: String::new(),
                cursor: None,
            });
        }
        events
    }

    /// Updates the compositor's `enable`/`disable` and cursor rectangle to
    /// match `want`.
    pub(crate) fn sync(&mut self, want: Option<Rect>) {
        let op = plan_sync(self.last_caret, want);
        self.last_caret = want;
        match op {
            SyncOp::None => {}
            SyncOp::Enable((x, y, w, h)) => {
                self.proxy.enable();
                self.proxy.set_cursor_rectangle(x, y, w, h);
                self.proxy.commit();
            }
            SyncOp::Move((x, y, w, h)) => {
                self.proxy.set_cursor_rectangle(x, y, w, h);
                self.proxy.commit();
            }
            SyncOp::Disable => {
                self.proxy.disable();
                self.proxy.commit();
            }
        }
    }
}

fn plan_sync(current: Option<Rect>, want: Option<Rect>) -> SyncOp {
    if current == want {
        return SyncOp::None;
    }
    match (current, want) {
        (None, Some(caret)) => SyncOp::Enable(cursor_rect(caret)),
        (Some(_), Some(caret)) => SyncOp::Move(cursor_rect(caret)),
        (Some(_), None) => SyncOp::Disable,
        (None, None) => SyncOp::None,
    }
}

/// Converts a logical-pixel caret rectangle into `zwp_text_input_v3`'s
/// surface-local integer rectangle.
#[allow(
    clippy::cast_possible_truncation,
    reason = "surface-local logical coordinates fit in i32"
)]
pub(crate) fn cursor_rect(caret: Rect) -> (i32, i32, i32, i32) {
    let finite = |v: f32| if v.is_finite() { v.round() } else { 0.0 };
    (
        finite(caret.x) as i32,
        finite(caret.y) as i32,
        finite(caret.width).max(0.0) as i32,
        finite(caret.height).max(0.0) as i32,
    )
}

/// Parses `zwp_text_input_v3.preedit_string` into text and a UTF-8 byte
/// cursor range on char boundaries.
pub(crate) fn parse_preedit(
    text: Option<&str>,
    cursor_begin: i32,
    cursor_end: i32,
) -> (String, Option<(usize, usize)>) {
    let text = text.unwrap_or_default().to_string();
    if cursor_begin < 0 || cursor_end < 0 {
        return (text, None);
    }
    let begin = floor_char_boundary(&text, usize::try_from(cursor_begin).unwrap_or(0));
    let end = floor_char_boundary(&text, usize::try_from(cursor_end).unwrap_or(0));
    (text, Some((begin.min(end), begin.max(end))))
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_rect_rounds_logical_coords_and_clamps_negative_sizes() {
        let rect = Rect {
            x: 12.6,
            y: 44.2,
            width: 1.8,
            height: 18.4,
        };
        assert_eq!(cursor_rect(rect), (13, 44, 2, 18));

        let neg = Rect {
            x: -2.0,
            y: 0.0,
            width: -5.0,
            height: f32::NAN,
        };
        assert_eq!(cursor_rect(neg), (-2, 0, 0, 0));
    }

    #[test]
    fn parse_preedit_handles_null_negative_cursor_and_utf8_boundaries() {
        assert_eq!(parse_preedit(None, 0, 0), (String::new(), Some((0, 0))));
        assert_eq!(
            parse_preedit(Some("にほん"), -1, -1),
            ("にほん".to_string(), None)
        );
        // Byte 4 is inside the second 3-byte char 'ほ' (bytes 3..6).
        assert_eq!(
            parse_preedit(Some("にほん"), 4, 99),
            ("にほん".to_string(), Some((3, 9)))
        );
    }

    #[test]
    fn sync_plan_enables_moves_and_disables_only_when_changed() {
        let a = Rect {
            x: 10.0,
            y: 20.0,
            width: 2.0,
            height: 16.0,
        };
        let b = Rect {
            x: 24.0,
            y: 20.0,
            width: 2.0,
            height: 16.0,
        };
        assert_eq!(plan_sync(None, None), SyncOp::None);
        assert_eq!(plan_sync(None, Some(a)), SyncOp::Enable((10, 20, 2, 16)));
        assert_eq!(plan_sync(Some(a), Some(a)), SyncOp::None);
        assert_eq!(plan_sync(Some(a), Some(b)), SyncOp::Move((24, 20, 2, 16)));
        assert_eq!(plan_sync(Some(b), None), SyncOp::Disable);
    }
}
