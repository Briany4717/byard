//! The characters that are pieces of a drawing: lines, blocks and the dots of
//! a graph. Drawn as boxes and not as letters, so that they meet from cell to
//! cell whatever the font, and a screen full of them is one batch.

use byard_core::render::{BoxInstance, Transform};

/// For each of `─` to `╋`, how thick its line is to the left, to the right, up
/// and down. Those of dashes are all zeros: a font draws them.
const LINES: &[u8; 0x4c * 4] = b"\
1100220000110022000000000000000000000000000000000101020101020202\
1001200110022002011002100120022010102010102020200111021101210112\
0122022102120222101120111021101210222021201220221101210112012201\
1102210212022202111021101210221011202120122022201111211112112211\
112111121122212112212112121222212212212212222222";

/// For each of `▖` to `▟`, which quarters it fills: up left, up right, down
/// left and down right.
const QUARTERS: [u8; 10] = [
    0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111,
];

/// A cell to draw in, in whole pixels, so that what is at its edge meets what
/// is at the next one's.
#[derive(Clone, Copy)]
pub(super) struct Cell {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// How thick a thin line is.
    pub line: f32,
}

impl Cell {
    /// Draws the part of the cell between two corners, each from `0` to `1`.
    fn part(self, from: [f32; 2], to: [f32; 2], color: [f32; 4], out: &mut Vec<BoxInstance>) {
        let across = |at: f32| (self.width * at).round();
        let down = |at: f32| (self.height * at).round();
        let (left, top) = (across(from[0]), down(from[1]));
        let size = [
            (across(to[0]) - left).max(1.0),
            (down(to[1]) - top).max(1.0),
        ];
        out.push(boxed(
            [self.x + left, self.y + top, size[0], size[1]],
            color,
        ));
    }

    /// Draws a line from the middle to each side that has one.
    fn lines(self, sides: &[u8], color: [f32; 4], out: &mut Vec<BoxInstance>) {
        let thick = |side: usize| f32::from(sides[side] - b'0') * self.line;
        let [left, right, up, down] = [thick(0), thick(1), thick(2), thick(3)];
        let middle = |size: f32, thick: f32| ((size - thick) / 2.0).round();
        // As far as the lines that cross it go, so that corners are whole.
        let (crossed, met) = (up.max(down), left.max(right));
        let (x, y) = (self.x, self.y);
        let (from, to) = (
            middle(self.width, crossed),
            middle(self.width, crossed) + crossed,
        );
        let (above, below) = (middle(self.height, met), middle(self.height, met) + met);
        let mut draw = |rect: [f32; 4]| {
            if rect[2] > 0.0 && rect[3] > 0.0 {
                out.push(boxed(rect, color));
            }
        };
        if left > 0.0 && left.to_bits() == right.to_bits() {
            draw([x, y + middle(self.height, left), self.width, left]);
        } else {
            draw([x, y + middle(self.height, left), to.max(from), left]);
            let width = self.width - from;
            draw([x + from, y + middle(self.height, right), width, right]);
        }
        if up > 0.0 && up.to_bits() == down.to_bits() {
            draw([x + middle(self.width, up), y, up, self.height]);
        } else {
            draw([x + middle(self.width, up), y, up, below.max(above)]);
            let height = self.height - above;
            draw([x + middle(self.width, down), y + above, down, height]);
        }
    }

    /// Draws `shape` in `color`, and says whether it is one of these.
    pub fn draw(self, shape: char, color: [f32; 4], out: &mut Vec<BoxInstance>) -> bool {
        let code = u32::from(shape);
        let eighth = |n: u32| f32::from(u8::try_from(n).unwrap_or(8)) / 8.0;
        let mut part = |from, to| self.part(from, to, color, out);
        match code {
            0x2500..=0x254b => {
                let at = (code as usize - 0x2500) * 4;
                let sides = &LINES[at..at + 4];
                if sides == b"0000" {
                    return false;
                }
                self.lines(sides, color, out);
            }
            // Round corners, drawn as the others are.
            0x256d => self.lines(b"0101", color, out),
            0x256e => self.lines(b"1001", color, out),
            0x256f => self.lines(b"1010", color, out),
            0x2570 => self.lines(b"0110", color, out),
            0x2580 => part([0.0, 0.0], [1.0, 0.5]),
            0x2581..=0x2588 => part([0.0, 1.0 - eighth(code - 0x2580)], [1.0, 1.0]),
            0x2589..=0x258f => part([0.0, 0.0], [eighth(0x2590 - code), 1.0]),
            0x2590 => part([0.5, 0.0], [1.0, 1.0]),
            0x2591..=0x2593 => {
                let [r, g, b, a] = color;
                let faint = [r, g, b, a * eighth((code - 0x2590) * 2)];
                self.part([0.0, 0.0], [1.0, 1.0], faint, out);
            }
            0x2594 => part([0.0, 0.0], [1.0, eighth(1)]),
            0x2595 => part([eighth(7), 0.0], [1.0, 1.0]),
            0x2596..=0x259f => {
                let filled = QUARTERS[code as usize - 0x2596];
                for (bit, x, y) in [(8, 0.0, 0.0), (4, 0.5, 0.0), (2, 0.0, 0.5), (1, 0.5, 0.5)] {
                    if filled & bit != 0 {
                        part([x, y], [x + 0.5, y + 0.5]);
                    }
                }
            }
            0x2800..=0x28ff => self.dots(code - 0x2800, color, out),
            _ => return false,
        }
        true
    }

    /// The dots of a character of braille, which graphs are made of.
    fn dots(self, which: u32, color: [f32; 4], out: &mut Vec<BoxInstance>) {
        // Down the left, down the right, and the two that came later below.
        const PLACES: [(f32, f32); 8] = [
            (0.25, 0.125),
            (0.25, 0.375),
            (0.25, 0.625),
            (0.75, 0.125),
            (0.75, 0.375),
            (0.75, 0.625),
            (0.25, 0.875),
            (0.75, 0.875),
        ];
        let size = (self.width / 4.0).round().max(1.0);
        for (bit, (x, y)) in PLACES.into_iter().enumerate() {
            if which & (1 << bit) != 0 {
                let at = |along: f32, whole: f32| (whole * along - size / 2.0).round();
                let (x, y) = (self.x + at(x, self.width), self.y + at(y, self.height));
                out.push(boxed([x, y, size, size], color));
            }
        }
    }
}

/// A box with square corners.
pub(super) fn boxed(rect: [f32; 4], color: [f32; 4]) -> BoxInstance {
    BoxInstance {
        rect,
        color,
        radii: [0.0; 4],
        transform: Transform::IDENTITY,
        smooth: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(shape: char) -> Vec<[f32; 4]> {
        let cell = Cell {
            x: 10.0,
            y: 20.0,
            width: 9.0,
            height: 18.0,
            line: 1.0,
        };
        let mut out = Vec::new();
        assert!(cell.draw(shape, [1.0; 4], &mut out), "{shape}");
        out.iter().map(|b| b.rect).collect()
    }

    /// Which sides of the cell what is drawn reaches: left, right, up, down.
    fn reaches(shape: char) -> [bool; 4] {
        let rects = drawn(shape);
        let any = |test: fn(&[f32; 4]) -> bool| rects.iter().any(test);
        [
            any(|r| r[0] <= 10.0),
            any(|r| r[0] + r[2] >= 19.0),
            any(|r| r[1] <= 20.0),
            any(|r| r[1] + r[3] >= 38.0),
        ]
    }

    #[test]
    fn a_line_reaches_the_sides_it_goes_to() {
        for (shape, sides) in [
            ('─', [true, true, false, false]),
            ('│', [false, false, true, true]),
            ('┌', [false, true, false, true]),
            ('┐', [true, false, false, true]),
            ('└', [false, true, true, false]),
            ('┛', [true, false, true, false]),
            ('├', [false, true, true, true]),
            ('┤', [true, false, true, true]),
            ('┬', [true, true, false, true]),
            ('┴', [true, true, true, false]),
            ('┼', [true; 4]),
            ('╋', [true; 4]),
            ('╭', [false, true, false, true]),
        ] {
            assert_eq!(reaches(shape), sides, "{shape}");
        }
    }

    #[test]
    fn every_line_is_as_thick_as_its_name_says() {
        // By their names in Unicode, one of each shape that mixes both.
        for (shape, lines) in [
            ('┍', "0201"),
            ('┎', "0102"),
            ('┑', "2001"),
            ('┕', "0210"),
            ('┙', "2010"),
            ('┝', "0211"),
            ('┞', "0121"),
            ('┟', "0112"),
            ('┠', "0122"),
            ('┡', "0221"),
            ('┢', "0212"),
            ('┥', "2011"),
            ('┭', "2101"),
            ('┮', "1201"),
            ('┰', "1102"),
            ('┱', "2102"),
            ('┶', "1210"),
            ('┹', "2120"),
            ('┽', "2111"),
            ('┾', "1211"),
            ('┿', "2211"),
            ('╀', "1121"),
            ('╁', "1112"),
            ('╂', "1122"),
            ('╃', "2121"),
            ('╄', "1221"),
            ('╅', "2112"),
            ('╆', "1212"),
            ('╇', "2221"),
            ('╈', "2212"),
            ('╉', "2122"),
            ('╊', "1222"),
        ] {
            let at = (u32::from(shape) as usize - 0x2500) * 4;
            assert_eq!(&LINES[at..at + 4], lines.as_bytes(), "{shape}");
        }
    }

    #[test]
    fn blocks_fill_their_part_of_the_cell() {
        assert_eq!(drawn('█'), [[10.0, 20.0, 9.0, 18.0]]);
        assert_eq!(drawn('▄'), [[10.0, 29.0, 9.0, 9.0]]);
        assert_eq!(drawn('▀'), [[10.0, 20.0, 9.0, 9.0]]);
        assert_eq!(drawn('▚').len(), 2);
        assert_eq!(drawn('⣿').len(), 8);
        assert!(
            drawn('⠀').is_empty(),
            "no dots is a shape with nothing in it"
        );
    }
}
