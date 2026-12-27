//! What the value controls look like, for whoever has laid one out.
//!
//! A program run by the interpreter and one compiled to native code each find
//! where a control is and what it holds in their own way. What is drawn there
//! is decided here once, so it is the same picture.

use crate::frame::{BoxInstance, DecoratedBox, RenderFrame, Transform};

mod field;
pub use field::{
    Field, PAD, PAD_Y, PLACEHOLDER_ALPHA, Preedit, SELECTION_ALPHA, field, indicator, long_field,
};
pub mod overlay;
pub mod screens;
pub mod scroll;

/// The least width and height a finger is given to press, in logical pixels
/// (RFC-0003 E8).
pub const HIT_MIN: f32 = 44.0;

/// How far a press may move and still be a tap, in logical pixels.
pub const TAP_SLOP: f32 = 8.0;
/// How long a press may take and still be a tap.
pub const TAP_MS: u64 = 500;
/// How long a press is held before it is a long one.
pub const LONG_PRESS_MS: u64 = 500;
/// How soon after a tap the next one makes a double tap of them.
pub const DOUBLE_TAP_MS: u64 = 300;

/// Where a press counts as one on the element at `rect`: at least
/// [`HIT_MIN`] both ways, around the middle of it and inside `parent`.
#[must_use]
pub fn hit_area([x, y, w, h]: [f32; 4], [px, py, pw, ph]: [f32; 4]) -> [f32; 4] {
    let (wide, tall) = (w.max(HIT_MIN), h.max(HIT_MIN));
    let left = x + w / 2.0 - wide / 2.0;
    let top = y + h / 2.0 - tall / 2.0;
    [
        left.clamp(px, (px + pw - wide).max(px)),
        top.clamp(py, (py + ph - tall).max(py)),
        wide,
        tall,
    ]
}

/// A linear RGBA colour.
type Color = [f32; 4];

/// What a control shows where it is off, empty or not reached yet.
const MUTED: Color = [0.40, 0.42, 0.48, 1.0];

/// The ring of a radio button that is not picked.
const RING: Color = [0.55, 0.57, 0.62, 1.0];

const WHITE: Color = [1.0; 4];

/// Where a control goes and how it is seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// Its box: x, y, width and height.
    pub rect: [f32; 4],
    /// The paint transform it is drawn with.
    pub transform: Transform,
    /// What the alpha of every piece is multiplied by.
    pub opacity: f32,
}

impl Spot {
    /// `color` as faded as the control is.
    #[must_use]
    pub fn color(&self, mut color: Color) -> Color {
        color[3] *= self.opacity;
        color
    }

    fn piece(&self, rect: [f32; 4], radius: f32, color: Color) -> BoxInstance {
        BoxInstance {
            rect,
            color,
            radii: [radius; 4],
            transform: self.transform,
            smooth: 0.0,
        }
    }

    /// The square a square control takes: as big as fits, in the middle.
    fn square(&self) -> [f32; 3] {
        let [x, y, w, h] = self.rect;
        let side = w.min(h);
        [x + (w - side) / 2.0, y + (h - side) / 2.0, side]
    }
}

fn decorated(base: BoxInstance) -> DecoratedBox {
    DecoratedBox {
        base,
        dirty: true,
        ..Default::default()
    }
}

/// Pushes a plain fill onto the pass its alpha belongs to: an opaque one onto
/// `SolidBox`, which writes depth and occludes, and a translucent one onto the
/// blended decorated pass, which only tests it. A translucent fill on the solid
/// pass would stamp a nearer depth over its whole rect and cull whatever later
/// passes draw beneath it.
pub fn push_fill(frame: &mut RenderFrame, fill: BoxInstance) {
    if fill.color[3] < 1.0 {
        frame.push_decorated(DecoratedBox {
            opacity: 1.0,
            ..decorated(fill)
        });
    } else {
        frame.push_instance(fill);
    }
}

/// A `Toggle`: a pill as tall as its box, in `accent` when it is on, and a
/// white thumb at the side it is turned to.
pub fn toggle(frame: &mut RenderFrame, spot: &Spot, on: bool, accent: Color) {
    let [x, y, w, h] = spot.rect;
    let track = spot.color(if on { accent } else { MUTED });
    frame.push_instance(spot.piece(spot.rect, h / 2.0, track));
    let pad = (h * 0.12).max(2.0);
    let thumb = (h - pad * 2.0).max(2.0);
    let at = if on { x + w - thumb - pad } else { x + pad };
    let white = spot.color(WHITE);
    frame.push_instance(spot.piece([at, y + pad, thumb, thumb], thumb / 2.0, white));
}

/// What a `Checkbox` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Nothing.
    Off,
    /// A tick.
    On,
    /// Neither one nor the other: a dash.
    Mixed,
}

/// A `Checkbox`: a rounded square, in `accent` when it is on or mixed, with a
/// tick or a dash over it in `ink`, or without one in whichever of black and
/// white reads better there. `border` is a width and a colour: one that is off
/// and has a border is only that.
pub fn checkbox(
    frame: &mut RenderFrame,
    spot: &Spot,
    mark: Mark,
    accent: Color,
    border: Option<(f32, Color)>,
    ink: Option<Color>,
) {
    let [x, y, side] = spot.square();
    let fill = if mark != Mark::Off {
        spot.color(accent)
    } else if border.is_some() {
        [0.0; 4]
    } else {
        spot.color(MUTED)
    };
    let (border_width, border_color) = border.unwrap_or_default();
    let square = spot.piece([x, y, side, side], (side * 0.18).max(2.0), fill);
    // The square goes on the blended pass, where the mark is too: what is
    // pushed after it lands on top.
    frame.push_decorated(DecoratedBox {
        border_width,
        border_color: spot.color(border_color),
        ..decorated(square)
    });
    let ink = spot.color(ink.unwrap_or_else(|| legible_on(fill)));
    match mark {
        Mark::Off => {}
        Mark::Mixed => {
            let (w, h) = (side * 0.5, (side * 0.12).max(2.0));
            let bar = [x + (side - w) / 2.0, y + (side - h) / 2.0, w, h];
            frame.push_decorated(decorated(spot.piece(bar, h / 2.0, ink)));
        }
        Mark::On => {
            let at = |u: f32, v: f32| [x + side * u, y + side * v];
            let strokes = [
                (at(0.26, 0.52), at(0.44, 0.70)),
                (at(0.41, 0.70), at(0.76, 0.32)),
            ];
            for (a, b) in strokes {
                stroke(frame, spot, a, b, (side * 0.13).max(2.0), ink);
            }
        }
    }
}

/// Black or white, whichever has the higher WCAG contrast on `fill`: black
/// wins when (L + 0.05)^2 >= 1.05 * 0.05.
fn legible_on(fill: Color) -> Color {
    let l = 0.2126 * fill[0] + 0.7152 * fill[1] + 0.0722 * fill[2];
    if (l + 0.05).powi(2) >= 1.05 * 0.05 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        WHITE
    }
}

/// One rounded stroke of thickness `t`: a quad turned to the segment's angle
/// about its middle.
fn stroke(frame: &mut RenderFrame, spot: &Spot, a: [f32; 2], b: [f32; 2], t: f32, color: Color) {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = (dx * dx + dy * dy).sqrt();
    let (cx, cy) = (f32::midpoint(a[0], b[0]), f32::midpoint(a[1], b[1]));
    let turned = Transform {
        rotate: dy.atan2(dx),
        origin: [cx, cy],
        ..Transform::IDENTITY
    };
    let quad = spot.piece([cx - len / 2.0, cy - t / 2.0, len, t], t / 2.0, color);
    frame.push_decorated(decorated(BoxInstance {
        transform: spot.transform.compose(&turned),
        ..quad
    }));
}

/// A `RadioButton`: a ring, and a dot in it when it is the one picked.
pub fn radio(frame: &mut RenderFrame, spot: &Spot, picked: bool, accent: Color) {
    let [x, y, side] = spot.square();
    // The dot is on the solid pass, beneath the ring, which is clear inside.
    if picked {
        let dot = side * 0.5;
        let inset = (side - dot) / 2.0;
        let rect = [x + inset, y + inset, dot, dot];
        frame.push_instance(spot.piece(rect, dot / 2.0, spot.color(accent)));
    }
    frame.push_decorated(DecoratedBox {
        border_width: (side * 0.12).max(2.0),
        border_color: spot.color(if picked { accent } else { RING }),
        ..decorated(spot.piece([x, y, side, side], side / 2.0, [0.0; 4]))
    });
}

/// Which of the `count` buttons of a group an arrow picks when the one at `picked`
/// is: the next or the one before, and round from the last to the first. With
/// none picked it is the first it comes to.
#[must_use]
pub fn next_radio(picked: Option<usize>, count: usize, forward: bool) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match (picked, forward) {
        (Some(at), true) if at < last => at + 1,
        (Some(at), false) if at > 0 => at - 1,
        (_, true) => 0,
        (_, false) => last,
    })
}

/// The cell an arrow, Home or End goes to from the one at `here`, among the
/// `count` cells of a grid in the order they are written (RFC-0067). `row` says
/// which row a cell is in and `enabled` whether it can be reached. `None` when
/// the key has nowhere to go.
///
/// A column is counted among all the cells of a row, so one that cannot be
/// reached does not shift those after it. Up and Down go to the first row that
/// has one to reach at that column, or at its end when it is shorter.
#[must_use]
pub fn next_cell(
    key: &str,
    here: usize,
    count: usize,
    row: impl Fn(usize) -> usize,
    enabled: impl Fn(usize) -> bool,
) -> Option<usize> {
    let starts = |at: usize| {
        let this = row(at);
        let same = (0..at).rev().take_while(|&i| row(i) == this).last();
        same.unwrap_or(at)
    };
    let ends = |at: usize| {
        let this = row(at);
        let same = (at..count).take_while(|&i| row(i) == this).last();
        same.unwrap_or(at)
    };
    let (first, last) = (starts(here), ends(here));
    let column = here - first;
    let next = match key {
        "ArrowRight" => (here + 1..count).find(|&i| enabled(i)),
        "ArrowLeft" => (0..here).rev().find(|&i| enabled(i)),
        "Home" => (first..=last).find(|&i| enabled(i)),
        "End" => (first..=last).rev().find(|&i| enabled(i)),
        "ArrowDown" => {
            let mut from = last + 1;
            loop {
                if from >= count {
                    break None;
                }
                let end = ends(from);
                let cell = (from + column).min(end);
                if enabled(cell) {
                    break Some(cell);
                }
                from = end + 1;
            }
        }
        "ArrowUp" => {
            let mut past = first;
            loop {
                let Some(end) = past.checked_sub(1) else {
                    break None;
                };
                let from = starts(end);
                let cell = (from + column).min(end);
                if enabled(cell) {
                    break Some(cell);
                }
                past = from;
            }
        }
        _ => None,
    };
    next.filter(|&at| at != here)
}

/// How far along its range `value` is, from 0 to 1.
#[must_use]
pub fn along(value: f32, min: f32, max: f32) -> f32 {
    if (max - min).abs() > f32::EPSILON {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// A `Slider`: a track filled in `accent` up to `along`, and a white thumb
/// with a ring of it there.
pub fn slider(frame: &mut RenderFrame, spot: &Spot, along: f32, accent: Color) {
    let [x, y, w, h] = spot.rect;
    let accent = spot.color(accent);
    let track = (h * 0.28).clamp(4.0, 8.0);
    let top = y + (h - track) / 2.0;
    frame.push_instance(spot.piece([x, top, w, track], track / 2.0, spot.color(MUTED)));
    let filled = along * w;
    if filled > 0.0 {
        frame.push_instance(spot.piece([x, top, filled, track], track / 2.0, accent));
    }
    let thumb = (h * 0.85).clamp(14.0, 22.0);
    let (left, up) = (x + along * (w - thumb), y + (h - thumb) / 2.0);
    frame.push_instance(spot.piece([left, up, thumb, thumb], thumb / 2.0, accent));
    let inner = thumb - 5.0;
    let rect = [left + 2.5, up + 2.5, inner, inner];
    frame.push_instance(spot.piece(rect, inner / 2.0, spot.color(WHITE)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCENT: Color = [0.1, 0.4, 0.9, 1.0];

    fn spot(rect: [f32; 4]) -> Spot {
        Spot {
            rect,
            transform: Transform::IDENTITY,
            opacity: 1.0,
        }
    }

    #[test]
    fn a_thumb_stays_on_its_track_at_both_ends() {
        for (at, on) in [(0.0, false), (1.0, true)] {
            let mut frame = RenderFrame::new();
            slider(&mut frame, &spot([10.0, 0.0, 200.0, 24.0]), at, ACCENT);
            toggle(&mut frame, &spot([10.0, 0.0, 50.0, 30.0]), on, ACCENT);
            for piece in frame.instances() {
                let [x, _, w, _] = piece.rect;
                assert!(x >= 10.0 && x + w <= 210.0, "{:?}", piece.rect);
            }
        }
    }

    #[test]
    fn a_mark_reads_on_whatever_it_is_over() {
        for (accent, ink) in [([1.0, 0.9, 0.2, 1.0], 0.0), ([0.0, 0.0, 0.3, 1.0], 1.0)] {
            let mut frame = RenderFrame::new();
            let at = spot([0.0, 0.0, 18.0, 18.0]);
            checkbox(&mut frame, &at, Mark::Mixed, accent, None, None);
            let dash = frame.decorated()[1].base.color;
            assert!((dash[0] - ink).abs() < f32::EPSILON, "{dash:?}");
        }
    }

    #[test]
    fn a_range_with_no_length_has_a_start() {
        assert!(along(3.0, 3.0, 3.0).abs() < f32::EPSILON);
        assert!((along(9.0, 0.0, 3.0) - 1.0).abs() < f32::EPSILON);
    }
}
