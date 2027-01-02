//! The colours of a terminal: sixteen with a name, which are the view's to
//! choose, and the ones a program makes itself.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use byard_core::render::rgba;

/// Where the three that are not one of the sixteen are among all of them.
const TEXT: usize = NamedColor::Foreground as usize;
const BACKGROUND: usize = NamedColor::Background as usize;
const CURSOR: usize = NamedColor::Cursor as usize;

/// A background that is none: what is behind the element is seen. Written as a
/// colour it is black that hides a part in 255, which is what alpha a colour
/// needs to have one.
const NOTHING: u32 = 0x01_00_00_00;

/// What the names stand for, each `0xRRGGBB`, or `0xAARRGGBB` for one that lets
/// what is behind be seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Palette {
    pub named: [u32; 16],
    pub text: u32,
    pub background: u32,
    pub cursor: u32,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            named: [
                0x1c_1f_26, 0xe0_6c_75, 0x98_c3_79, 0xe5_c0_7b, 0x61_af_ef, 0xc6_78_dd, 0x56_b6_c2,
                0xab_b2_bf, 0x5c_63_70, 0xf0_82_8a, 0xb1_d7_8f, 0xf2_d0_8f, 0x7f_c1_f7, 0xd5_94_e8,
                0x72_cc_d6, 0xf2_f4_f8,
            ],
            text: 0xd7_da_e0,
            background: NOTHING,
            cursor: 0xd7_da_e0,
        }
    }
}

const fn hex(rgb: Rgb) -> u32 {
    u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b])
}

impl Palette {
    /// The colour at `index`, of the 256 and the three after them.
    fn at(&self, index: usize) -> u32 {
        match index {
            0..=15 => self.named[index],
            // A cube of six steps a side.
            16..=231 => {
                let step = |n: usize| [0, 0x5f, 0x87, 0xaf, 0xd7, 0xff][n % 6];
                let at = index - 16;
                step(at / 36) << 16 | step(at / 6) << 8 | step(at)
            }
            232..=255 => {
                let grey = u32::try_from(index - 232).unwrap_or(0) * 10 + 8;
                grey << 16 | grey << 8 | grey
            }
            BACKGROUND => self.background,
            CURSOR => self.cursor,
            _ => self.text,
        }
    }

    /// The colour at `index`, for a program that asks.
    pub fn rgb(&self, index: usize) -> Rgb {
        let [_, r, g, b] = self.at(index).to_be_bytes();
        Rgb { r, g, b }
    }

    /// What `color` is painted in, with what the program itself changed in
    /// `own`. `dim` is for text it wants fainter.
    pub fn paint(&self, color: Color, own: &Colors, dim: bool) -> [f32; 4] {
        // The names of the faint ones come after the three.
        const DIM: usize = NamedColor::DimBlack as usize;
        const DIM_TEXT: usize = NamedColor::DimForeground as usize;
        let (index, dim) = match color {
            Color::Spec(rgb) => return fainter(rgba(hex(rgb)), dim),
            Color::Indexed(index) => (usize::from(index), dim),
            Color::Named(name) => match name as usize {
                index @ DIM..=266 => (index - DIM, true),
                DIM_TEXT => (TEXT, true),
                index => (index, dim),
            },
        };
        let changed = own[index].map(hex);
        let color = changed.unwrap_or_else(|| self.at(index));
        if color == NOTHING {
            return [0.0; 4];
        }
        fainter(rgba(color), dim)
    }

    /// The colour text on `color` is told apart in: the background's, or the
    /// one of black and white that is farther when that lets others through.
    pub fn against(&self, color: [f32; 4]) -> [f32; 4] {
        let [r, g, b, a] = rgba(self.background);
        if a >= 1.0 {
            return [r, g, b, a];
        }
        let light = 0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2];
        let other = if light > 0.18 { 0.0 } else { 1.0 };
        [other, other, other, 1.0]
    }
}

fn fainter([r, g, b, a]: [f32; 4], dim: bool) -> [f32; 4] {
    [r, g, b, if dim { a * 0.6 } else { a }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_colour_there_is_has_a_place() {
        let palette = Palette::default();
        assert_eq!(palette.at(1), 0xe0_6c_75);
        assert_eq!(palette.at(16), 0);
        assert_eq!(palette.at(21), 0x00_00_ff);
        assert_eq!(palette.at(196), 0xff_00_00);
        assert_eq!(palette.at(231), 0xff_ff_ff);
        assert_eq!(palette.at(232), 0x08_08_08);
        assert_eq!(palette.at(255), 0xee_ee_ee);
        let none = Colors::default();
        let named = |name| palette.paint(Color::Named(name), &none, false);
        assert_eq!(named(NamedColor::Foreground), rgba(palette.text));
        assert_eq!(named(NamedColor::BrightForeground), rgba(palette.text));
        let [r, .., a] = named(NamedColor::DimRed);
        assert_eq!((r, a), (rgba(palette.named[1])[0], 0.6));
        assert!(
            named(NamedColor::Background)[3] <= 0.0,
            "what is behind is seen"
        );
    }

    #[test]
    fn a_program_may_change_one() {
        let mut own = Colors::default();
        own[2] = Some(Rgb { r: 1, g: 2, b: 3 });
        let green = Palette::default().paint(Color::Indexed(2), &own, false);
        assert_eq!(green, rgba(0x01_02_03));
    }

    #[test]
    fn a_letter_under_the_cursor_is_read() {
        let mut palette = Palette::default();
        assert_eq!(palette.against([1.0; 4]), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(palette.against([0.0, 0.0, 0.0, 1.0]), [1.0; 4]);
        palette.background = 0x10_20_30;
        assert_eq!(palette.against([1.0; 4]), rgba(0x10_20_30));
    }
}
