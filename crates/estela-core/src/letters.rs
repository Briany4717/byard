//! The outlines of a text's letters, at any weight.
//!
//! A text on a board is paths like the rest of it, so it can be melted, cut and seen
//! through. An app that draws it from byld sets it with its own faces.

use std::sync::Arc;

use kurbo::{Affine, BezPath, Rect};
use skrifa::instance::{Location, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};

use crate::shape::{Align, Face, Text};

/// How far apart the lines of a text are, in sizes of it.
pub const LEADING: f64 = 1.25;

/// The two faces texts are set in. With none, a text has a box and no letters.
#[derive(Debug, Clone, Default)]
pub struct Letters {
    /// The bytes of [`Face::Sans`].
    pub sans: Option<Arc<[u8]>>,
    /// The bytes of [`Face::Mono`].
    pub mono: Option<Arc<[u8]>>,
}

/// Takes an outline as a font gives it, with its feet at zero and up over zero.
struct Pen {
    path: BezPath,
    by: Affine,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> kurbo::Point {
        self.by * kurbo::Point::new(f64::from(x), -f64::from(y))
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.at(x, y);
        self.path.move_to(p);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.at(x, y);
        self.path.line_to(p);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (c, p) = (self.at(cx, cy), self.at(x, y));
        self.path.quad_to(c, p);
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (a, b, p) = (self.at(ax, ay), self.at(bx, by), self.at(x, y));
        self.path.curve_to(a, b, p);
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

impl Letters {
    fn face(&self, face: Face) -> Option<FontRef<'_>> {
        let bytes = match face {
            Face::Sans => self.sans.as_ref(),
            Face::Mono => self.mono.as_ref(),
        };
        FontRef::new(bytes?).ok()
    }

    /// Where the letters of `text` go: each with its place, and how wide each line is.
    fn lay(
        text: &Text,
        font: &FontRef<'_>,
        location: &Location,
    ) -> Vec<(f64, Vec<(skrifa::GlyphId, f64)>)> {
        #[allow(clippy::cast_possible_truncation, reason = "a size in points")]
        let size = Size::new(text.size as f32);
        let metrics = font.glyph_metrics(size, location);
        let chars = font.charmap();
        text.text
            .split('\n')
            .map(|line| {
                let mut wide = 0.0;
                let glyphs = line
                    .chars()
                    .map(|c| {
                        let glyph = chars.map(c).unwrap_or_default();
                        let at = wide;
                        wide += f64::from(metrics.advance_width(glyph).unwrap_or(0.0));
                        (glyph, at)
                    })
                    .collect();
                (wide, glyphs)
            })
            .collect()
    }

    fn location(font: &FontRef<'_>, text: &Text) -> Location {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a weight is under a thousand"
        )]
        font.axes().location([("wght", text.weight as f32)])
    }

    /// Its outlines where it stands.
    #[must_use]
    pub fn outline(&self, text: &Text) -> BezPath {
        let mut path = BezPath::new();
        let Some(font) = self.face(text.face) else {
            return path;
        };
        let location = Self::location(&font, text);
        let outlines = font.outline_glyphs();
        #[allow(clippy::cast_possible_truncation, reason = "a size in points")]
        let size = Size::new(text.size as f32);
        let mut foot = text.at.y;
        for (wide, glyphs) in Self::lay(text, &font, &location) {
            let start = text.at.x - before(text.align, wide);
            for (glyph, at) in glyphs {
                let Some(outline) = outlines.get(glyph) else {
                    continue;
                };
                let mut pen = Pen {
                    path: BezPath::new(),
                    by: Affine::translate((start + at, foot)),
                };
                let settings = DrawSettings::unhinted(size, &location);
                if outline.draw(settings, &mut pen).is_ok() {
                    path.extend(pen.path);
                }
            }
            foot += text.size * LEADING;
        }
        path
    }

    /// The box of its lines, whatever its letters are.
    #[must_use]
    pub fn bounds(&self, text: &Text) -> Rect {
        let lines: Vec<f64> = match self.face(text.face) {
            Some(font) => {
                let location = Self::location(&font, text);
                Self::lay(text, &font, &location)
                    .into_iter()
                    .map(|(wide, _)| wide)
                    .collect()
            }
            None => text
                .text
                .split('\n')
                .map(|line| line.chars().map(|_| text.size * 0.55).sum())
                .collect(),
        };
        let wide = lines.iter().copied().fold(text.size * 0.2, f64::max);
        let left = text.at.x - before(text.align, wide);
        let more: f64 = lines.iter().skip(1).map(|_| text.size * LEADING).sum();
        Rect::new(
            left,
            text.at.y - text.size * 0.95,
            left + wide,
            text.at.y + text.size * 0.25 + more,
        )
    }
}

fn before(align: Align, wide: f64) -> f64 {
    match align {
        Align::Start => 0.0,
        Align::Center => wide / 2.0,
        Align::End => wide,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kurbo::{Point, Shape as _};

    /// The faces Iris reads in.
    pub(crate) fn letters() -> Letters {
        let read = |name: &str| {
            let at = concat!(env!("CARGO_MANIFEST_DIR"), "/../iris/assets/fonts/");
            Some(std::fs::read(format!("{at}{name}")).unwrap().into())
        };
        Letters {
            sans: read("MonaSans-Variable.ttf"),
            mono: read("GeistMono-Variable.ttf"),
        }
    }

    pub(crate) fn text(says: &str) -> Text {
        Text {
            at: Point::new(10.0, 50.0),
            text: says.to_string(),
            size: 40.0,
            weight: 400.0,
            face: Face::Sans,
            align: Align::Start,
        }
    }

    #[test]
    fn letters_stand_on_their_line_and_get_heavier() {
        let letters = letters();
        let regular = letters.outline(&text("H"));
        let bounds = regular.bounding_box();
        assert!((bounds.y1 - 50.0).abs() < 0.01, "{bounds:?}");
        assert!(bounds.x0 > 10.0 && bounds.height() > 25.0);
        let bold = letters.outline(&Text {
            weight: 800.0,
            ..text("H")
        });
        assert!(bold.area().abs() > regular.area().abs() * 1.3);
    }

    #[test]
    fn a_text_is_placed_by_its_middle_and_goes_on_in_the_next_line() {
        let letters = letters();
        let one = letters.bounds(&text("Hello"));
        let middle = letters.bounds(&Text {
            align: Align::Center,
            ..text("Hello\nyou")
        });
        assert!((middle.center().x - 10.0).abs() < 1e-6);
        assert!((middle.height() - one.height() - 50.0).abs() < 1e-6);
    }
}
