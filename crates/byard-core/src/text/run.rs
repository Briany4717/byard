//! One run of text turned into glyphs: the one place it happens, for measuring
//! it and for painting it, so that both agree on where every letter is.

use std::hash::Hasher;
use std::sync::Arc;

use glyphon::cosmic_text::{Align, AttrsList, Font, ShapeGlyph};
use glyphon::{Attrs, Buffer, FontSystem, Shaping, fontdb};

use super::TextFace;

/// How many axes besides the weight a run's letters are placed by. No font in
/// use has more that change a width.
const MAX_AXES: usize = 6;

/// The axes of a variable font a run sets besides its weight (`variations`,
/// RFC-0054), for where they put its letters: a wider `wdth` sets them further
/// apart.
///
/// Made where a run is measured or shaped and gone after. What stays, a text in
/// the layout or a size in the cache, holds [`to_keep`](Self::to_keep): eight
/// bytes for the runs that set none, which is nearly all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Axes {
    /// Tag and value. A slot nothing took has a tag of zeros, and none after it
    /// is taken.
    set: [([u8; 4], f32); MAX_AXES],
}

impl Axes {
    /// Those of `variations` that may move a letter. The shaper has the weight,
    /// and `FILL` and `GRAD` are the axes that by their definition change no
    /// width, so an icon that fills up lays nothing out again.
    #[must_use]
    pub fn of(variations: Option<&[([u8; 4], f32)]>) -> Self {
        let mut out = Self::default();
        let named = variations.unwrap_or_default().iter();
        let others = named.filter(|(tag, _)| ![*b"wght", *b"FILL", *b"GRAD"].contains(tag));
        for (slot, axis) in out.set.iter_mut().zip(others) {
            *slot = *axis;
        }
        out
    }

    /// These, for something that stays: nothing when there are none.
    #[must_use]
    pub fn to_keep(self) -> Option<Box<Self>> {
        (!self.taken().is_empty()).then(|| Box::new(self))
    }

    /// Those that [`to_keep`](Self::to_keep) kept.
    #[must_use]
    pub fn kept_by(kept: Option<&Self>) -> Self {
        kept.copied().unwrap_or_default()
    }

    fn taken(&self) -> &[([u8; 4], f32)] {
        let n = self
            .set
            .iter()
            .take_while(|(tag, _)| *tag != [0; 4])
            .count();
        &self.set[..n]
    }

    /// Every axis, as numbers a layout's digest can take in.
    pub fn numbers(&self) -> impl Iterator<Item = f32> + '_ {
        self.taken()
            .iter()
            .flat_map(|&(tag, value)| [f32::from_bits(u32::from_be_bytes(tag)), value])
    }

    /// Feeds every axis to `hasher`.
    pub fn hash_into(&self, hasher: &mut impl Hasher) {
        for (tag, value) in self.taken() {
            hasher.write(tag);
            hasher.write_u32(value.to_bits());
        }
    }
}

/// A run and everything that decides its glyphs but its size, which is the
/// buffer's.
#[derive(Clone, Copy)]
pub(crate) struct Run<'a> {
    pub family: Option<&'a str>,
    pub face: TextFace,
    /// What each of its glyphs carries.
    pub metadata: usize,
    pub align: Option<Align>,
}

impl Run<'_> {
    fn attrs(&self, tracking: f32) -> Attrs<'_> {
        Attrs::new()
            .family(super::family_of(self.family))
            .weight(glyphon::Weight(self.face.weight))
            .letter_spacing(tracking)
            .metadata(self.metadata)
    }

    /// Sets `text` in `buffer`, in place of what it held, and shapes it.
    pub(crate) fn shape(&self, fonts: &mut FontSystem, buffer: &mut Buffer, text: &str) {
        let tracking = self.face.spacing.tracking;
        buffer.set_text(
            fonts,
            &super::shapeable(text),
            &self.attrs(tracking),
            Shaping::Advanced,
            self.align,
        );
        buffer.shape_until_scroll(fonts, false);
        if !self.face.axes.taken().is_empty() {
            self.follow_axes(fonts, buffer);
        }
    }

    /// Moves the letters of a shaped `buffer` to where the run's axes put them.
    ///
    /// The shaper sets no axis but the weight. What another one adds to a
    /// letter's width is asked of the font and given as that letter's spacing,
    /// so lines break, wrap and align by the letters that are drawn.
    fn follow_axes(&self, fonts: &mut FontSystem, buffer: &mut Buffer) {
        let tracking = self.face.spacing.tracking;
        let mut widths = Widths::default();
        let mut moved = false;
        for line in &mut buffer.lines {
            let Some(shaped) = line.shape_opt() else {
                continue;
            };
            let mut list: Option<AttrsList> = None;
            let words = shaped.spans.iter().flat_map(|span| &span.words);
            let letters = words.flat_map(|word| word.glyphs.chunk_by(|a, b| a.start == b.start));
            for letter in letters {
                // A mark over a letter has no width of its own, and the spacing
                // is added to every glyph of the letter.
                let extra: f32 = letter
                    .iter()
                    .filter(|g| (g.x_advance - tracking).abs() > 1e-6)
                    .map(|g| widths.extra(fonts, g, self.face.axes.taken()))
                    .sum();
                let (Some(glyph), true) = (letter.first(), extra.abs() > 1e-5) else {
                    continue;
                };
                #[allow(clippy::cast_precision_loss)]
                let each = extra / letter.len() as f32;
                list.get_or_insert_with(|| AttrsList::new(&self.attrs(tracking)))
                    .add_span(glyph.start..glyph.end, &self.attrs(tracking + each));
            }
            if let Some(list) = list {
                moved |= line.set_attrs_list(list);
            }
        }
        if moved {
            buffer.shape_until_scroll(fonts, false);
        }
    }
}

/// How much wider axes make the glyphs of the faces a run is set in.
#[derive(Default)]
struct Widths {
    faces: Vec<Face>,
}

struct Face {
    id: fontdb::ID,
    weight: fontdb::Weight,
    /// `None` for a face that is gone or has no axes.
    font: Option<Arc<Font>>,
    /// Where it is with the run's axes, and with its weight alone.
    set: Vec<i16>,
    plain: Vec<i16>,
}

impl Widths {
    /// What `axes` add to the width of `glyph`, as a part of the run's size.
    fn extra(
        &mut self,
        fonts: &mut FontSystem,
        glyph: &ShapeGlyph,
        axes: &[([u8; 4], f32)],
    ) -> f32 {
        let (id, weight) = (glyph.font_id, glyph.font_weight);
        let known = self
            .faces
            .iter()
            .position(|f| f.id == id && f.weight == weight);
        let at = known.unwrap_or_else(|| {
            self.faces.push(Face::new(fonts, id, weight, axes));
            self.faces.len() - 1
        });
        self.faces[at].extra(glyph.glyph_id)
    }
}

impl Face {
    fn new(
        fonts: &mut FontSystem,
        id: fontdb::ID,
        weight: fontdb::Weight,
        axes: &[([u8; 4], f32)],
    ) -> Self {
        let font = fonts.get_font(id, weight);
        let coords = |named: &[([u8; 4], f32)]| -> Vec<i16> {
            let Some(font) = &font else {
                return Vec::new();
            };
            let font = font.as_swash();
            let all = crate::encoder::variation_glyphs::all_axes(font, named, weight.0);
            font.variations().normalized_coords(all).collect()
        };
        let (set, plain) = (coords(axes), coords(&[]));
        Self {
            id,
            weight,
            font: font.filter(|_| set != plain),
            set,
            plain,
        }
    }

    fn extra(&self, glyph: u16) -> f32 {
        let Some(font) = &self.font else {
            return 0.0;
        };
        let font = font.as_swash();
        let width = |coords: &[i16]| {
            let metrics = font.glyph_metrics(coords);
            metrics.advance_width(glyph) / f32::from(metrics.units_per_em().max(1))
        };
        width(&self.set) - width(&self.plain)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TextMeasurer, TypeSpacing};
    use super::*;

    const TITLES: &[u8] =
        include_bytes!("../../../byard-cli/examples/assets/fonts/MonaSans-Variable.ttf");

    fn set_at(wdth: f32) -> TextFace {
        TextFace {
            weight: 600,
            spacing: TypeSpacing::default(),
            axes: Axes::of(Some(&[(*b"wdth", wdth), (*b"wght", 600.0)])),
        }
    }

    #[test]
    fn a_narrower_font_is_measured_narrower() {
        let mut m = TextMeasurer::new();
        let family = m.register_family(&Arc::from(TITLES));
        let family = family.as_deref();
        assert!(family.is_some());
        let words = "A wide title over two words";
        let plain = m.measure(words, 40.0, 600, family);
        let same = m.measure(words, 40.0, set_at(100.0), family);
        let narrow = m.measure(words, 40.0, set_at(75.0), family);
        assert_eq!(plain, same);
        assert!(narrow.0 < plain.0 * 0.9, "{narrow:?} {plain:?}");
        assert!((narrow.1 - plain.1).abs() < 1e-3);
        // It breaks where its own letters do: what fits on one line at 75 does
        // not at 100.
        let room = Some(narrow.0 + 1.0);
        let lines = |m: &mut TextMeasurer, at| m.measure_wrapped(words, 40.0, room, at, family).1;
        assert!(lines(&mut m, set_at(75.0)) < lines(&mut m, set_at(100.0)));
    }

    #[test]
    fn only_an_axis_that_may_move_a_letter_counts() {
        let still = [(*b"FILL", 1.0), (*b"GRAD", 200.0), (*b"wght", 700.0)];
        assert_eq!(Axes::of(Some(&still)), Axes::default());
        assert_eq!(Axes::of(None), Axes::default());
        assert!(Axes::default().to_keep().is_none());
        let wide = Axes::of(Some(&[(*b"wdth", 80.0)]));
        assert_eq!(wide.numbers().count(), 2);
        assert_eq!(Axes::kept_by(wide.to_keep().as_deref()), wide);
    }
}
