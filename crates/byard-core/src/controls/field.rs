//! A `TextField`, of one line or of several: its text, its selection, what an
//! input method is composing, and the caret.

use std::sync::Arc;

use super::{Color, Spot, push_fill};
use crate::edit::{EditState, FieldFont, Multi, floor_char_boundary, line_of};
use crate::frame::{Rect, RenderFrame, TextAlign, TextInputState, TextLine, Variations};
use crate::text::TypeSpacing;

/// The space at each side of the text, for a field that writes none.
pub const PAD: f32 = 10.0;

/// The space above and below the text of a field of several lines that writes
/// none.
pub const PAD_Y: f32 = 8.0;

/// How much of the text's colour a placeholder has.
pub const PLACEHOLDER_ALPHA: f32 = 0.55;

/// How much of the accent's colour a selection has.
pub const SELECTION_ALPHA: f32 = 0.3;

/// The caret is 1.5 wide and stands between two letters.
const CARET_DX: f32 = -0.5;
const CARET_WIDTH: f32 = 1.5;

/// How wide a selected line break is drawn.
const NEWLINE_STUB: f32 = 5.0;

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
        tell_caret(frame, spot, [caret_x, text_y], size);
    }
    if clipped {
        frame.end_clip();
    }
    dx
}

/// Draws a field of several lines (RFC-0064), whose text begins at `text`
/// before any scrolling. `editing` is its caret and its selection, while it is
/// the one being edited; one that is not is `scrolled` down that far.
///
/// The text is one wrapped run, moved up by the scroll and cut at the content
/// box. The caret and the selection come from the same lines the model edits.
pub fn long_field(
    frame: &mut RenderFrame,
    spot: &Spot,
    field: &Field<'_>,
    text: [f32; 2],
    scrolled: f32,
    editing: Option<&mut EditState>,
    within: &mut Multi<'_>,
) {
    let [x, y] = text;
    let (size, line_h) = (field.font.size, within.line_h);
    let preedit = field.preedit.filter(|p| !p.text.is_empty());
    let hinting = field.value.is_empty() && preedit.is_none();
    let marks = match editing {
        Some(state) => Marks::find(field.value, preedit, state, within),
        None => Marks {
            scroll: scrolled,
            ..Marks::default()
        },
    };
    let top = y - marks.scroll;
    let bar = |(line, from, to): Span, below: f32, tall: f32, color: Color| {
        #[allow(clippy::cast_precision_loss)]
        let line_y = top + line as f32 * line_h;
        spot.piece([x + from, line_y + below, to - from, tall], 0.0, color)
    };
    // A pixel more than the lines, for the rounding layout does.
    let view = Rect::new(x - 2.0, y, within.width + 4.0, within.view_h + 1.0);
    let cut = frame.upright(spot.transform).bounds_of(view);
    frame.begin_clip(cut);
    for &span in &marks.selection {
        push_fill(frame, bar(span, 0.0, line_h, spot.color(field.selection)));
    }
    let (shown, color) = match &marks.composed {
        Some(composed) => (composed.as_str(), field.ink),
        None if hinting => (field.placeholder, field.hint),
        None => (field.value, field.ink),
    };
    if !shown.is_empty() {
        let line = run_at(frame, spot, field, [x, top], shown, spot.color(color));
        let width = within.width * spot.transform.uniform_scale();
        frame.push_text_wrapped(line, Some(width));
    }
    if field.focused {
        // §5 of RFC-0040: the whole preedit thinly underlined, the IME's
        // cursor range thickly.
        for &(span, thick) in &marks.underlines {
            frame.push_instance(bar(span, size + 1.0, thick, spot.color(field.ink)));
        }
        let (line, along) = marks.caret;
        let start = along + CARET_DX;
        if field.caret && preedit.is_none_or(|p| p.cursor.is_some()) {
            let span = (line, start, start + CARET_WIDTH);
            frame.push_instance(bar(span, 0.0, size, spot.color(field.ink)));
        }
        #[allow(clippy::cast_precision_loss)]
        let caret = [x + start, top + line as f32 * line_h];
        tell_caret(frame, spot, caret, size);
    }
    frame.end_clip();
}

/// Tells the platform where the caret is, for its candidate window (RFC-0040
/// §4): in viewport space, so through the field's transform.
fn tell_caret(frame: &mut RenderFrame, spot: &Spot, [x, y]: [f32; 2], tall: f32) {
    let [ax, ay] = spot.transform.apply_point([x, y]);
    let [bx, by] = spot.transform.apply_point([x + CARET_WIDTH, y + tall]);
    frame.set_text_input(TextInputState {
        secret: false,
        caret: Rect::new(ax.min(bx), ay.min(by), (bx - ax).abs(), (by - ay).abs()),
    });
}

/// Pushes a piece of the field's text.
fn push_run(
    frame: &mut RenderFrame,
    spot: &Spot,
    field: &Field<'_>,
    at: [f32; 2],
    text: &str,
    color: Color,
) {
    if !text.is_empty() {
        let line = run_at(frame, spot, field, at, text, color);
        frame.push_text(line);
    }
}

/// A piece of the field's text. Glyphs carry no transform of their own
/// (RFC-0011), so it is put where the transform takes it, as a `Text` is.
fn run_at(
    frame: &mut RenderFrame,
    spot: &Spot,
    field: &Field<'_>,
    at: [f32; 2],
    text: &str,
    color: Color,
) -> TextLine {
    let [x, y] = spot.transform.apply_point(at);
    let text = frame.copy_text(text);
    TextLine {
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
    }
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

/// A part of a line: which one, and from where to where in it, in pixels.
type Span = (usize, f32, f32);

/// Where the caret and the selection of a field of several lines are (RFC-0064).
#[derive(Default)]
struct Marks {
    /// The caret's line, and how far into it the caret is.
    caret: (usize, f32),
    selection: Vec<Span>,
    /// How far the text has scrolled to keep the caret in view.
    scroll: f32,
    /// The value with the preedit in it, at the caret, so the text after the
    /// caret wraps and moves out of its way (RFC-0040 §1).
    composed: Option<String>,
    /// Under the preedit, with how thick each is.
    underlines: Vec<(Span, f32)>,
}

impl Marks {
    fn find(
        value: &str,
        preedit: Option<Preedit<'_>>,
        state: &mut EditState,
        within: &mut Multi<'_>,
    ) -> Self {
        state.multiline = true;
        state.sync_and_select(value);
        let mut at = Self::default();
        let (count, len) = if let Some(Preedit { text, cursor }) = preedit {
            let start = state.caret.min(value.len());
            let composed = [&value[..start], text, &value[start..]].concat();
            let lines = (within.lines_of)(&composed);
            // The IME's cursor inside the preedit, else its end.
            let cursor = cursor.unwrap_or((text.len(), text.len()));
            let from = start + floor_char_boundary(text, cursor.0);
            let end = start + floor_char_boundary(text, cursor.1);
            let whole = (start, start + text.len(), 1.0);
            for (from, to, thick) in [whole, (from, end, 2.0)] {
                for (i, &(first, last)) in lines.iter().enumerate() {
                    let (from, to) = (from.max(first), to.min(last));
                    if to > from {
                        let mut along = |upto: usize| (within.measure)(&composed[first..upto]);
                        let span = (i, along(from), along(to));
                        at.underlines.push((span, thick));
                    }
                }
            }
            let line = line_of(&lines, end);
            let first = lines.get(line).map_or(0, |line| line.0);
            at.caret = (line, (within.measure)(&composed[first..end]));
            let len = composed.len();
            at.composed = Some(composed);
            (lines.len(), len)
        } else {
            at.caret = state.caret_line(value, within);
            let (from, to) = state.range();
            let selects = state.has_selection();
            let lines = state.lines(value, within);
            if selects {
                at.select(value, lines, (from, to), &mut *within.measure);
            }
            (lines.len(), value.len())
        };
        state.follow_caret_y(at.caret.0, count, within.line_h, within.view_h, len);
        at.scroll = state.scroll_y;
        at
    }

    /// Marks what is from `lo` to `hi`. A line break is a little past the end of
    /// its line, so an empty line is not a gap in the selection.
    fn select(
        &mut self,
        value: &str,
        lines: &[(usize, usize)],
        (lo, hi): (usize, usize),
        measure: &mut dyn FnMut(&str) -> f32,
    ) {
        for (i, &(start, end)) in lines.iter().enumerate() {
            let (from, to) = (lo.max(start), hi.min(end));
            let breaks = lines.get(i + 1).is_some_and(|next| next.0 > end);
            let past = if breaks && lo <= end && hi > end {
                NEWLINE_STUB
            } else {
                0.0
            };
            if to > from {
                let left = measure(&value[start..from]);
                let right = measure(&value[start..to]) + past;
                self.selection.push((i, left, right));
            } else if past > 0.0 {
                let left = measure(&value[start..end]);
                self.selection.push((i, left, left + past));
            }
        }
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
