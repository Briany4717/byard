//! A `TextField` of one line: its text, its selection, what an input method
//! is composing, and the caret.

use std::sync::Arc;

use super::{Color, Spot, push_fill};
use crate::edit::{EditState, FieldFont, floor_char_boundary};
use crate::frame::{Rect, RenderFrame, TextAlign, TextInputState, TextLine, Variations};
use crate::text::TypeSpacing;

/// The space at each side of the text, for a field that writes none.
pub const PAD: f32 = 10.0;

/// How much of the text's colour a placeholder has.
pub const PLACEHOLDER_ALPHA: f32 = 0.55;

/// How much of the accent's colour a selection has.
pub const SELECTION_ALPHA: f32 = 0.3;

/// The caret is 1.5 wide and stands between two letters.
const CARET_DX: f32 = -0.5;
const CARET_WIDTH: f32 = 1.5;

/// The text an input method is composing, and its cursor in it when it shows
/// one.
#[derive(Clone, Copy, Debug)]
pub struct Preedit<'a> {
    /// The text so far, which is no part of the value yet.
    pub text: &'a str,
    /// Its cursor, as a range of bytes of the text.
    pub cursor: Option<(usize, usize)>,
}

/// What a field shows.
#[derive(Debug)]
pub struct Field<'a> {
    /// What it holds.
    pub value: &'a str,
    /// What it shows while it holds nothing.
    pub placeholder: &'a str,
    /// What is being composed at its caret.
    pub preedit: Option<Preedit<'a>>,
    /// What its text is set in.
    pub font: &'a FieldFont,
    /// The axes of its font.
    pub variations: Option<Variations>,
    /// The colour of what it holds, and of its caret.
    pub ink: Color,
    /// The colour of its placeholder.
    pub hint: Color,
    /// Behind what is selected.
    pub selection: Color,
    /// The space at each side of its text.
    pub pad: f32,
    /// Where its text sits when there is room.
    pub align: TextAlign,
    /// Whether it has the keyboard.
    pub focused: bool,
    /// Whether its caret is drawn: not in the half of a blink it is off.
    pub caret: bool,
}

/// The line under a field that has the keyboard.
pub fn indicator(frame: &mut RenderFrame, spot: &Spot, accent: Color) {
    let [x, y, w, h] = spot.rect;
    frame.push_instance(spot.piece([x, y + h - 2.0, w, 2.0], 0.0, spot.color(accent)));
}

/// Draws a field, and gives back how far its text is from where it starts for
/// the way it is aligned. `editing` is its caret and its selection, while it is
/// the one being edited.
pub fn field(
    frame: &mut RenderFrame,
    spot: &Spot,
    field: &Field<'_>,
    editing: Option<&mut EditState>,
    measure: &mut dyn FnMut(&str) -> f32,
) -> f32 {
    let [x, y, w, h] = spot.rect;
    let size = field.font.size;
    // The caret and the selection are as tall as the letters' size; the line
    // the letters stand in is taller. Both are centred in the field.
    let text_y = y + (h - size) / 2.0;
    let line_y = y + (h - TypeSpacing::default().line_px(size)) / 2.0;
    // The content box the text lives in; a longer text scrolls inside it.
    let view_w = (w - field.pad * 2.0).max(1.0);
    let preedit = field.preedit.filter(|p| !p.text.is_empty());
    let hinting = field.value.is_empty() && preedit.is_none();
    let (shown, color) = if hinting {
        (field.placeholder, field.hint)
    } else {
        (field.value, field.ink)
    };
    let color = spot.color(color);
    let being_edited = editing.is_some();
    let at = Places::find(field, preedit, view_w, editing, measure);

    // What is drawn is the value, or the placeholder in its place, and the
    // preedit after the caret.
    let aligned = matches!(field.align, TextAlign::Center | TextAlign::End);
    let own_w = |measure: &mut dyn FnMut(&str) -> f32| {
        if shown.is_empty() {
            0.0
        } else {
            measure(shown)
        }
    };
    let dx = if aligned {
        let drawn = if being_edited && !hinting {
            at.value_w
        } else {
            own_w(measure)
        };
        let free = (view_w - drawn - at.preedit_w).max(0.0);
        if field.align == TextAlign::Center {
            free / 2.0
        } else {
            free
        }
    } else {
        0.0
    };
    let left = x + field.pad;
    let origin = left + dx - at.scroll;
    // The text is cut at the content box when it overflows it, which is the
    // only time it can reach outside. One that is not being edited does not
    // scroll, so what it shows is cut there too.
    let clipped = if being_edited {
        at.value_w + at.preedit_w > view_w
    } else {
        own_w(measure) > view_w
    };
    if clipped {
        let view = Rect::new(left, y, view_w, h);
        let cut = frame.upright(spot.transform).bounds_of(view);
        frame.begin_clip(cut);
    }

    if let Some((from, to)) = at.selection.filter(|(from, to)| to > from) {
        let rect = [origin + from, text_y - 1.0, to - from, size + 2.0];
        push_fill(frame, spot.piece(rect, 0.0, spot.color(field.selection)));
    }

    let run = |frame: &mut RenderFrame, x: f32, text: &str| {
        push_run(frame, spot, field, [x, line_y], text, color);
    };
    // A preedit is drawn at the caret, so the part of the value after the
    // caret moves out of its way (RFC-0040 §1).
    if preedit.is_some() && at.caret < field.value.len() {
        let (head, tail) = field.value.split_at(at.caret);
        run(frame, origin, head);
        run(frame, origin + at.caret_x + at.preedit_w, tail);
    } else {
        run(frame, origin, shown);
    }

    if field.focused {
        let start = origin + at.caret_x;
        let mut caret_x = start + CARET_DX;
        if let Some(preedit) = preedit {
            run(frame, start, preedit.text);
            // §5: the whole preedit thinly underlined, the IME's cursor range,
            // the active clause on IMEs that use it, thickly.
            let under = line_y + size + 1.0;
            frame.push_instance(spot.piece([start, under, at.preedit_w, 1.0], 0.0, color));
            if let Some((from, to)) = at.preedit_at.filter(|(from, to)| to > from) {
                let bar = [start + from, under, to - from, 2.0];
                frame.push_instance(spot.piece(bar, 0.0, color));
            }
            caret_x += at.preedit_at.map_or(at.preedit_w, |(_, to)| to);
        }
        // `None` from the IME hides its cursor; the caret's place is still
        // told, since the candidate window needs one.
        if field.caret && preedit.is_none_or(|p| p.cursor.is_some()) {
            let caret = [caret_x, text_y, CARET_WIDTH, size];
            frame.push_instance(spot.piece(caret, 0.0, spot.color(field.ink)));
        }
        // RFC-0040 §4: where the platform puts its candidate window, in
        // viewport space, so through the field's transform.
        let [ax, ay] = spot.transform.apply_point([caret_x, text_y]);
        let [bx, by] = spot
            .transform
            .apply_point([caret_x + CARET_WIDTH, text_y + size]);
        frame.set_text_input(TextInputState {
            caret: Rect::new(ax.min(bx), ay.min(by), (bx - ax).abs(), (by - ay).abs()),
        });
    }
    if clipped {
        frame.end_clip();
    }
    dx
}

/// Pushes a piece of the field's text. Glyphs carry no transform of their own
/// (RFC-0011), so it is put where the transform takes it, as a `Text` is.
fn push_run(
    frame: &mut RenderFrame,
    spot: &Spot,
    field: &Field<'_>,
    at: [f32; 2],
    text: &str,
    color: Color,
) {
    if text.is_empty() {
        return;
    }
    let [x, y] = spot.transform.apply_point(at);
    let text = frame.copy_text(text);
    frame.push_text(TextLine {
        align: TextAlign::Start,
        max_lines: 0,
        ellipsis: false,
        weight: field.font.face.weight,
        family: field.font.family.as_ref().map(Arc::clone),
        variations: field.variations.as_ref().map(Arc::clone),
        spacing: field.font.face.spacing,
        x,
        y,
        text,
        font_size: field.font.size * spot.transform.uniform_scale(),
        color,
        dirty: true,
    });
}

/// Where the caret and the selection of a field are, in pixels from the start
/// of its text (RFC-0041).
#[derive(Default)]
struct Places {
    /// The caret, as a byte of the value and as a place.
    caret: usize,
    caret_x: f32,
    value_w: f32,
    selection: Option<(f32, f32)>,
    /// How far the text has scrolled to keep the caret in view.
    scroll: f32,
    preedit_w: f32,
    /// The IME's cursor inside the preedit.
    preedit_at: Option<(f32, f32)>,
}

impl Places {
    fn find(
        field: &Field<'_>,
        preedit: Option<Preedit<'_>>,
        view_w: f32,
        editing: Option<&mut EditState>,
        measure: &mut dyn FnMut(&str) -> f32,
    ) -> Self {
        let (value, font) = (field.value, field.font);
        let mut at = Self {
            caret: value.len(),
            ..Self::default()
        };
        let Some(state) = editing else {
            return at;
        };
        if let Some(Preedit { text, cursor }) = preedit {
            at.preedit_w = measure(text);
            at.preedit_at = cursor.map(|(from, to)| {
                let mut place = |upto: usize| measure(&text[..floor_char_boundary(text, upto)]);
                (place(from), place(to))
            });
        }
        state.sync_and_select(value);
        at.caret = state.caret;
        at.caret_x = state.x_of(value, font, state.caret, measure);
        at.value_w = state.x_of(value, font, value.len(), measure);
        if state.has_selection() && preedit.is_none() {
            let (from, to) = state.range();
            at.selection = Some((
                state.x_of(value, font, from, measure),
                state.x_of(value, font, to, measure),
            ));
        }
        let cursor = at.caret_x + at.preedit_at.map_or(at.preedit_w, |(_, to)| to);
        state.follow_caret(cursor, at.value_w + at.preedit_w, view_w);
        at.scroll = state.scroll;
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Transform;
    use crate::text::TextFace;

    /// Draws `value` in a field 100 wide whose letters are 10 wide, with the
    /// caret at its end.
    fn drawn(value: &str, focused: bool) -> RenderFrame {
        let font = FieldFont {
            size: 16.0,
            face: TextFace::from(400),
            family: None,
        };
        let shown = Field {
            value,
            placeholder: "Name",
            preedit: None,
            font: &font,
            variations: None,
            ink: [1.0; 4],
            hint: [0.5; 4],
            selection: [0.2; 4],
            pad: PAD,
            align: TextAlign::Start,
            focused,
            caret: true,
        };
        let spot = Spot {
            rect: [0.0, 0.0, 100.0, 36.0],
            transform: Transform::IDENTITY,
            opacity: 1.0,
        };
        let mut editing = EditState::default();
        editing.sync(value);
        editing.caret = value.len();
        editing.anchor = value.len();
        let mut frame = RenderFrame::new();
        #[allow(clippy::cast_precision_loss)]
        let mut wide = |text: &str| text.chars().count() as f32 * 10.0;
        let state = focused.then_some(&mut editing);
        field(&mut frame, &spot, &shown, state, &mut wide);
        frame
    }

    #[test]
    fn an_empty_field_shows_its_placeholder_and_one_with_the_keyboard_a_caret() {
        let frame = drawn("", false);
        assert_eq!(frame.texts()[0].text, "Name");
        assert!(frame.instances().is_empty() && frame.text_input().is_none());
        let frame = drawn("ab", true);
        let [caret] = frame.instances() else {
            panic!("a caret and nothing else");
        };
        assert!((caret.rect[0] - (PAD + 20.0 + CARET_DX)).abs() < f32::EPSILON);
        assert!(frame.text_input().is_some());
    }

    #[test]
    fn a_text_longer_than_its_field_is_cut_and_scrolled_to_the_caret() {
        let frame = drawn("abcdefghijkl", true);
        assert_eq!(frame.clips().len(), 1);
        assert!(frame.texts()[0].x < PAD);
        let caret = frame.instances()[0].rect[0];
        assert!((PAD..=90.0).contains(&caret), "{caret}");
        // One that is only read is cut too, from its start.
        let frame = drawn("abcdefghijkl", false);
        assert_eq!(frame.clips().len(), 1);
        assert!((frame.texts()[0].x - PAD).abs() < f32::EPSILON);
    }
}
