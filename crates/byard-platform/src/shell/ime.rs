//! Text input (IME) over `zwp_text_input_v3`, mapped onto [`ImeEvent`] the way
//! winit 0.30 maps it on Wayland (RFC-0040 §3/§4): the compositor's `enter`
//! enables the input when the focused surface has a text field, `leave`
//! disables it, and `preedit_string`/`commit_string`/`done` become preedit and
//! commit events. One `zwp_text_input_v3` per seat, registered on the surface
//! it entered, so the caret rectangle follows the field the frame just
//! presented reports.
//!
//! The event-to-[`ImeEvent`] mapping is pure, so it is unit-tested here without
//! a compositor.

use std::sync::Mutex;

use byard_core::frame::TextInputState;
use byard_core::{ImeEvent, SurfaceId};
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    self, ContentHint, ContentPurpose,
};

pub(crate) use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
pub(crate) use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::ZwpTextInputV3;

use super::Shell;

/// The preedit the compositor last sent, pending its `done`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Preedit {
    text: String,
    cursor_begin: Option<usize>,
    cursor_end: Option<usize>,
}

/// What one `zwp_text_input_v3` carries between its events: the surface it
/// entered (which a `done` is about), and what is pending for that `done`.
/// Behind a mutex because the event's user data must be `Sync`.
#[derive(Default)]
pub(crate) struct TextInputData {
    inner: Mutex<TextInputDataInner>,
}

#[derive(Default)]
struct TextInputDataInner {
    entered: Option<WlSurface>,
    pending_commit: Option<String>,
    pending_preedit: Option<Preedit>,
}

/// The cursor index `raw` into `text`, when it names a char boundary: a
/// compositor sends byte offsets, and a multi-byte char's middle is not one.
fn boundary(text: &str, raw: i32) -> Option<usize> {
    usize::try_from(raw)
        .ok()
        .and_then(|i| text.is_char_boundary(i).then_some(i))
}

/// The preedit a `preedit_string` event carries, its cursor indices kept only
/// where they name char boundaries.
fn preedit(text: Option<String>, cursor_begin: i32, cursor_end: i32) -> Preedit {
    let text = text.unwrap_or_default();
    Preedit {
        cursor_begin: boundary(&text, cursor_begin),
        cursor_end: boundary(&text, cursor_end),
        text,
    }
}

/// The IME events one `done` carries, in order: clear the preedit unless all
/// that follows is a new one, then the commit, then the preedit. The mapping
/// is winit's on Wayland.
fn done_events(pending_commit: Option<String>, pending_preedit: Option<Preedit>) -> Vec<ImeEvent> {
    let mut out = Vec::new();
    if pending_commit.is_some() || pending_preedit.is_none() {
        out.push(ImeEvent::Preedit {
            text: String::new(),
            cursor: None,
        });
    }
    if let Some(text) = pending_commit {
        out.push(ImeEvent::Commit(text));
    }
    if let Some(p) = pending_preedit {
        let cursor = p.cursor_begin.map(|b| (b, p.cursor_end.unwrap_or(b)));
        out.push(ImeEvent::Preedit {
            text: p.text,
            cursor,
        });
    }
    out
}

/// The cursor rectangle of a caret, in the surface's logical pixels the
/// protocol takes.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a caret is a small positive rectangle of logical pixels"
)]
fn cursor_rectangle(caret: byard_core::frame::Rect) -> (i32, i32, i32, i32) {
    (
        caret.x.round() as i32,
        caret.y.round() as i32,
        caret.width.round() as i32,
        caret.height.round() as i32,
    )
}

/// What kind of text `field` takes, and what an input method may do with it: a
/// password is not learned, and nothing is suggested for it.
fn content_type(field: TextInputState) -> (ContentHint, ContentPurpose) {
    if field.secret {
        (
            ContentHint::HiddenText | ContentHint::SensitiveData,
            ContentPurpose::Password,
        )
    } else {
        (ContentHint::None, ContentPurpose::Normal)
    }
}

/// Tells the compositor about `field`, pending the commit.
fn send_field(
    input: &ZwpTextInputV3,
    field: TextInputState,
    context: Option<&byard_core::frame::SurroundingText>,
) {
    let (hint, purpose) = content_type(field);
    input.set_content_type(hint, purpose);
    send_context(input, context);
    let (x, y, w, h) = cursor_rectangle(field.caret);
    input.set_cursor_rectangle(x, y, w, h);
}

fn send_context(input: &ZwpTextInputV3, context: Option<&byard_core::frame::SurroundingText>) {
    if let Some(c) = context {
        input.set_surrounding_text(c.text.clone(), c.cursor, c.anchor);
    } else {
        input.set_surrounding_text(String::new(), 0, 0);
    }
}

impl Shell {
    /// Binds `zwp_text_input_manager_v3`, when the compositor offers it. The
    /// manager has no events of its own.
    pub(crate) fn bind_text_input(&mut self, globals: &GlobalList) {
        self.text_input = globals.bind(&self.qh, 1..=1, ()).ok();
    }

    /// Makes the seat's `zwp_text_input_v3`, when the manager is bound.
    pub(crate) fn make_text_input(&self, seat: &WlSeat) -> Option<ZwpTextInputV3> {
        self.text_input
            .as_ref()
            .map(|m| m.get_text_input(seat, &self.qh, TextInputData::default()))
    }

    /// The compositor turned text input on for `surface`: the text input of
    /// every seat that entered it is enabled when the surface has a focused
    /// text field, as winit does on `enter`.
    fn text_input_enter(
        &mut self,
        input: &ZwpTextInputV3,
        data: &TextInputData,
        surface: &WlSurface,
    ) {
        if let Ok(mut d) = data.inner.lock() {
            d.entered = Some(surface.clone());
        }
        let Some(id) = self.find(surface) else {
            return;
        };
        let allowed = self.surfs.get(id).is_some_and(|s| s.ime.is_some());
        if let Some(surf) = self.surfs.get_mut(id) {
            if !surf.text_inputs.iter().any(|t| t == input) {
                surf.text_inputs.push(input.clone());
            }
        }
        if allowed {
            input.enable();
            if let Some(surf) = self.surfs.get(id) {
                if let Some(field) = surf.ime {
                    send_field(input, field, surf.surrounding.as_deref());
                }
            }
            input.commit();
            self.host.on_ime(id, ImeEvent::Enabled);
        }
    }

    /// The compositor turned text input off for `surface`: always disabled, as
    /// winit does on `leave`.
    fn text_input_leave(
        &mut self,
        input: &ZwpTextInputV3,
        data: &TextInputData,
        surface: &WlSurface,
    ) {
        if let Ok(mut d) = data.inner.lock() {
            d.entered = None;
        }
        let Some(id) = self.find(surface) else {
            return;
        };
        if let Some(surf) = self.surfs.get_mut(id) {
            surf.text_inputs.retain(|t| t != input);
        }
        input.disable();
        input.commit();
        self.host.on_ime(id, ImeEvent::Disabled);
    }

    /// The compositor applied what it had pending: the preedit and the commit
    /// become the IME events of the surface the input entered.
    fn text_input_done(&mut self, data: &TextInputData) {
        let (entered, events) = {
            let Ok(mut d) = data.inner.lock() else {
                return;
            };
            let events = done_events(d.pending_commit.take(), d.pending_preedit.take());
            (d.entered.clone(), events)
        };
        let Some(id) = entered.as_ref().and_then(|s| self.find(s)) else {
            return;
        };
        for event in events {
            self.host.on_ime(id, event);
        }
    }

    /// Turns the IME of each of `ids` on or off and moves its candidate window
    /// to follow the focused field's caret, as the frames just presented
    /// report it (RFC-0040 §4). Called after each round of presented frames.
    pub(crate) fn sync_ime(&mut self, ids: &[SurfaceId]) {
        for &id in ids {
            let want = self.host.text_input(id);
            let Some(surf) = self.surfs.get_mut(id) else {
                continue;
            };
            let context = want.and_then(|_| self.host.surrounding_text(id));
            if surf.ime == want && surf.surrounding == context {
                continue;
            }
            surf.surrounding = context;
            let prev = std::mem::replace(&mut surf.ime, want);
            let inputs: Vec<ZwpTextInputV3> = surf.text_inputs.clone();
            for input in inputs {
                match (prev, want) {
                    (was, Some(field)) => {
                        if was.is_none() {
                            input.enable();
                        }
                        send_field(&input, field, surf.surrounding.as_deref());
                        input.commit();
                    }
                    (Some(_), None) => {
                        input.disable();
                        input.commit();
                    }
                    (None, None) => {}
                }
            }
            match (prev, want) {
                (None, Some(_)) => self.host.on_ime(id, ImeEvent::Enabled),
                (Some(_), None) => self.host.on_ime(id, ImeEvent::Disabled),
                (Some(_), Some(_)) | (None, None) => {}
            }
        }
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for Shell {
    fn event(
        _: &mut Self,
        _: &ZwpTextInputManagerV3,
        _: <ZwpTextInputManagerV3 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTextInputV3, TextInputData> for Shell {
    fn event(
        state: &mut Self,
        input: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        data: &TextInputData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                state.text_input_enter(input, data, &surface);
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                state.text_input_leave(input, data, &surface);
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                if let Ok(mut d) = data.inner.lock() {
                    d.pending_preedit = Some(preedit(text, cursor_begin, cursor_end));
                }
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                if let Ok(mut d) = data.inner.lock() {
                    d.pending_preedit = None;
                    d.pending_commit = text;
                }
            }
            zwp_text_input_v3::Event::Done { .. } => state.text_input_done(data),
            // Surrounding-text deletion is not used either: the engine owns
            // the value.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_index_names_a_char_boundary_or_it_is_dropped() {
        assert_eq!(boundary("abc", 2), Some(2));
        assert_eq!(boundary("abc", -1), None);
        assert_eq!(boundary("abc", 99), None);
        // "é" is two bytes: offset 1 is its middle, not a boundary.
        assert_eq!(boundary("éx", 1), None);
        assert_eq!(boundary("éx", 2), Some(2));
    }

    #[test]
    fn a_preedit_keeps_its_cursor_only_at_char_boundaries() {
        let p = preedit(Some("にほ".to_string()), 3, 6);
        assert_eq!(
            p,
            Preedit {
                text: "にほ".to_string(),
                cursor_begin: Some(3),
                cursor_end: Some(6),
            }
        );
        let p = preedit(Some("にほ".to_string()), 1, 4);
        assert_eq!(p.cursor_begin, None);
        assert_eq!(p.cursor_end, None);
        // No text at all comes as `None`, and means empty.
        assert_eq!(preedit(None, 0, 0).text, "");
    }

    #[test]
    fn a_done_clears_the_preedit_then_commits_then_preedits_again() {
        // A commit: the preedit is cleared first, then the text committed,
        // and no new preedit follows.
        assert_eq!(
            done_events(Some("か".to_string()), None),
            vec![
                ImeEvent::Preedit {
                    text: String::new(),
                    cursor: None
                },
                ImeEvent::Commit("か".to_string()),
            ]
        );
        // A preedit only: kept, because what follows is a new preedit, so no
        // clearing event first.
        let p = preedit(Some("に".to_string()), 0, 3);
        assert_eq!(
            done_events(None, Some(p.clone())),
            vec![ImeEvent::Preedit {
                text: "に".to_string(),
                cursor: Some((0, 3)),
            }]
        );
        // A preedit whose cursor begin is missing: the range is (end, end) of
        // begin, or hidden when there is no begin at all.
        let mut p = preedit(Some("ab".to_string()), 0, 2);
        p.cursor_begin = None;
        assert_eq!(
            done_events(None, Some(p)),
            vec![ImeEvent::Preedit {
                text: "ab".to_string(),
                cursor: None,
            }]
        );
        // Nothing pending at all: just the clear.
        assert_eq!(
            done_events(None, None),
            vec![ImeEvent::Preedit {
                text: String::new(),
                cursor: None,
            }]
        );
        // Both: clear, commit, then the new preedit.
        let p = preedit(Some("ほ".to_string()), 0, 3);
        assert_eq!(
            done_events(Some("か".to_string()), Some(p)),
            vec![
                ImeEvent::Preedit {
                    text: String::new(),
                    cursor: None
                },
                ImeEvent::Commit("か".to_string()),
                ImeEvent::Preedit {
                    text: "ほ".to_string(),
                    cursor: Some((0, 3)),
                },
            ]
        );
    }

    #[test]
    fn a_preedit_cursor_range_defaults_to_the_begin_when_the_end_is_missing() {
        let mut p = preedit(Some("abc".to_string()), 1, 0);
        p.cursor_end = None;
        let events = done_events(None, Some(p));
        assert_eq!(
            events,
            vec![ImeEvent::Preedit {
                text: "abc".to_string(),
                cursor: Some((1, 1)),
            }]
        );
    }
}
