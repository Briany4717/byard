//! Colours, gradients and strokes.
//!
//! A gradient is Byard's own (RFC-0035): up to eight colours over the box of the
//! shape, so what is chosen here is what `gradient:` says in byld, and nothing is
//! lost on the way to an app.

use std::fmt;

use kurbo::{Point, Rect};

use crate::geom::{Cap, Join};

/// How many colours a gradient may have: as many as the engine draws.
pub const MOST_STOPS: usize = 8;

/// A colour as it is written: sRGB and how much of it there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// How much of it there is, 255 for all.
    pub a: u8,
}

/// A number from 0 to 1 as a byte.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "held between 0 and 255 just before"
)]
fn byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn share(v: u8) -> f64 {
    f64::from(v) / 255.0
}

/// An sRGB channel as linear light.
#[must_use]
pub fn to_linear(c: f64) -> f64 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light as an sRGB channel.
#[must_use]
pub fn from_linear(c: f64) -> f64 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

impl Rgba {
    /// Black.
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    /// White.
    pub const WHITE: Self = Self::rgb(255, 255, 255);

    /// All of a colour.
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Reads `#RGB`, `#RRGGBB` or `#RRGGBBAA`, with or without its `#`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().trim_start_matches('#');
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let two = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        let one = |i: usize| Some(u8::from_str_radix(hex.get(i..=i)?, 16).ok()? * 17);
        match hex.len() {
            3 => Some(Self::rgb(one(0)?, one(1)?, one(2)?)),
            6 => Some(Self::rgb(two(0)?, two(2)?, two(4)?)),
            8 => Some(Self {
                a: two(6)?,
                ..Self::rgb(two(0)?, two(2)?, two(4)?)
            }),
            _ => None,
        }
    }

    /// It with `alpha` of it, from 0 to 1.
    #[must_use]
    pub fn faded(self, alpha: f64) -> Self {
        Self {
            a: byte(share(self.a) * alpha),
            ..self
        }
    }

    /// The number byld writes it as, `0xAARRGGBB`, or `0xRRGGBB` when it is whole.
    #[must_use]
    pub fn byld(self) -> String {
        let Self { r, g, b, a } = self;
        if a == 255 {
            format!("0x{r:02X}{g:02X}{b:02X}")
        } else {
            format!("0x{a:02X}{r:02X}{g:02X}{b:02X}")
        }
    }

    /// Its place in `OKLab`: how light it is, and how far to red and to yellow.
    #[must_use]
    pub fn oklab(self) -> [f64; 3] {
        let [r, g, b] = [self.r, self.g, self.b].map(|c| to_linear(share(c)));
        let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
        let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
        let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
        let [l, m, s] = [l, m, s].map(f64::cbrt);
        [
            0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
            1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
            0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
        ]
    }

    /// The colour at a place of `OKLab`, the nearest a screen has.
    #[must_use]
    pub fn from_oklab([l, a, b]: [f64; 3], alpha: f64) -> Self {
        let x = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
        let y = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
        let z = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;
        let [x, y, z] = [x, y, z].map(|v| v * v * v);
        let r = 4.076_741_662_1 * x - 3.307_711_591_3 * y + 0.230_969_929_2 * z;
        let g = -1.268_438_004_6 * x + 2.609_757_401_1 * y - 0.341_319_396_5 * z;
        let b = -0.004_196_086_3 * x - 0.703_418_614_7 * y + 1.707_614_701_0 * z;
        let [r, g, b] = [r, g, b].map(|c| byte(from_linear(c.max(0.0))));
        Self {
            r,
            g,
            b,
            a: byte(alpha),
        }
    }

    /// The colour `t` of the way to `other`, through `OKLab`, as the engine's
    /// animations go.
    #[must_use]
    pub fn mixed(self, other: Self, t: f64) -> Self {
        if t <= 0.0 {
            return self;
        }
        if t >= 1.0 {
            return other;
        }
        let (a, b) = (self.oklab(), other.oklab());
        let (from, to) = (share(self.a), share(other.a));
        let alpha = from + (to - from) * t;
        if alpha <= 0.0 {
            return Self { a: 0, ..other };
        }
        // Weighed by how much there is of each, so one that is not there gives
        // no hue.
        let at = |i: usize| (a[i] * from * (1.0 - t) + b[i] * to * t) / alpha;
        Self::from_oklab([at(0), at(1), at(2)], alpha)
    }

    /// Its hue in degrees, how full it is and its value, each of the last two
    /// from 0 to 1.
    #[must_use]
    pub fn hsv(self) -> [f64; 3] {
        let [r, g, b] = [self.r, self.g, self.b].map(share);
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let gap = most - least;
        let hue = if gap <= 0.0 {
            0.0
        } else if self.r >= self.g && self.r >= self.b {
            60.0 * ((g - b) / gap).rem_euclid(6.0)
        } else if self.g >= self.b {
            60.0 * ((b - r) / gap + 2.0)
        } else {
            60.0 * ((r - g) / gap + 4.0)
        };
        [hue, if most > 0.0 { gap / most } else { 0.0 }, most]
    }

    /// The colour of a hue in degrees, how full it is and its value.
    #[must_use]
    pub fn from_hsv([hue, full, value]: [f64; 3], alpha: u8) -> Self {
        let channel = |n: f64| {
            let k = (n + hue / 60.0).rem_euclid(6.0);
            byte(value - value * full * k.min(4.0 - k).clamp(0.0, 1.0))
        };
        Self {
            r: channel(5.0),
            g: channel(3.0),
            b: channel(1.0),
            a: alpha,
        }
    }
}

impl fmt::Display for Rgba {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { r, g, b, a } = self;
        if *a == 255 {
            write!(f, "#{r:02X}{g:02X}{b:02X}")
        } else {
            write!(f, "#{r:02X}{g:02X}{b:02X}{a:02X}")
        }
    }
}

/// A copy of `text` without cloning its buffer through `Clone`.
pub(crate) fn copy_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    out.push_str(text);
    out
}

/// A colour of a drawing: its own, or one of the document's by its name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ink {
    /// Written where it is used.
    Own(Rgba),
    /// One of the palette's, and how much of it.
    Named(String, u8),
}

impl Ink {
    /// Reads `#RRGGBB`, or `@name` and `@name/50` for half of a palette's colour.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let Some(named) = text.trim().strip_prefix('@') else {
            return Rgba::parse(text).map(Self::Own);
        };
        let (name, much) = named.split_once('/').unwrap_or((named, "100"));
        let much = much.parse::<f64>().ok()?;
        (!name.is_empty()).then(|| Self::Named(name.to_string(), byte(much / 100.0)))
    }

    /// A copy of this ink.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        match self {
            Self::Own(c) => Self::Own(*c),
            Self::Named(name, a) => Self::Named(copy_text(name), *a),
        }
    }

    /// It with `alpha` of it, from 0 to 1, whatever it had.
    #[must_use]
    pub fn at_alpha(&self, alpha: f64) -> Self {
        match self {
            Self::Own(c) => Self::Own(Rgba {
                a: byte(alpha),
                ..*c
            }),
            Self::Named(name, _) => Self::Named(copy_text(name), byte(alpha)),
        }
    }

    /// How much of it there is, from 0 to 1.
    #[must_use]
    pub fn alpha(&self) -> f64 {
        match self {
            Self::Own(c) => share(c.a),
            Self::Named(_, a) => share(*a),
        }
    }
}

impl fmt::Display for Ink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Own(c) => c.fmt(f),
            Self::Named(name, 255) => write!(f, "@{name}"),
            Self::Named(name, a) => write!(f, "@{name}/{}", (share(*a) * 100.0).round()),
        }
    }
}

/// One colour of a gradient and where it is, from 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    /// Where.
    pub at: f64,
    /// What.
    pub ink: Ink,
}

impl Stop {
    /// A copy of this stop.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            at: self.at,
            ink: self.ink.duplicate(),
        }
    }
}

/// The way a gradient goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Sweep {
    /// Across the shape, along an angle.
    #[default]
    Linear,
    /// Out from a centre.
    Radial,
    /// Round a centre.
    Conic,
    /// Along the line of a stroke, from its start to its end.
    Along,
}

impl Sweep {
    /// Every one of them, with its name.
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Linear, "linear"),
        (Self::Radial, "radial"),
        (Self::Conic, "conic"),
        (Self::Along, "along"),
    ];

    /// Its name.
    #[must_use]
    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(s, _)| *s == self)
            .map_or("linear", |(_, name)| name)
    }

    /// The one named `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(s, _)| *s)
    }
}

/// Several colours over the box of a shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    /// The way it goes.
    pub sweep: Sweep,
    /// Its angle in degrees: 0 goes right and 90 down.
    pub angle: f64,
    /// Its centre as shares of the box.
    pub center: (f64, f64),
    /// How far a radial one reaches, as a share of half of the box's longer side.
    pub radius: f64,
    /// Its colours in order, two at least and [`MOST_STOPS`] at most.
    pub stops: Vec<Stop>,
}

impl Gradient {
    /// From `a` to `b`, from the top to the bottom.
    #[must_use]
    pub fn between(a: Ink, b: Ink) -> Self {
        Self {
            sweep: Sweep::Linear,
            angle: 90.0,
            center: (0.5, 0.5),
            radius: 1.0,
            stops: vec![Stop { at: 0.0, ink: a }, Stop { at: 1.0, ink: b }],
        }
    }

    /// Where a point is on it, from 0 to 1. `x` and `y` are shares of the box, which
    /// is `width` by `height`. It is what `gradient.wgsl` works out, so a picture
    /// written to a file is the one on the screen.
    #[must_use]
    pub fn place(&self, (x, y): (f64, f64), (width, height): (f64, f64)) -> f64 {
        match self.sweep {
            Sweep::Linear | Sweep::Along => {
                let (dy, dx) = self.angle.to_radians().sin_cos();
                let reach = (dx.abs() * 0.5 + dy.abs() * 0.5).max(1e-9);
                (((x - 0.5) * dx + (y - 0.5) * dy) / reach * 0.5 + 0.5).clamp(0.0, 1.0)
            }
            Sweep::Radial => {
                let long = width.max(height).max(1e-9);
                let dx = (x - self.center.0) * 2.0 * width / long;
                let dy = (y - self.center.1) * 2.0 * height / long;
                (dx.hypot(dy) / self.radius.max(1e-6)).clamp(0.0, 1.0)
            }
            Sweep::Conic => {
                let (dx, dy) = (x - self.center.0, y - self.center.1);
                let turn = (dy.atan2(dx) - self.angle.to_radians()) / std::f64::consts::TAU;
                turn.rem_euclid(1.0)
            }
        }
    }

    /// A copy of this gradient.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            sweep: self.sweep,
            angle: self.angle,
            center: self.center,
            radius: self.radius,
            stops: self.stops.iter().map(Stop::duplicate).collect(),
        }
    }

    /// Adds a colour at `at`, the one that is there already.
    pub fn add_stop(&mut self, at: f64, ink: Ink) -> Option<usize> {
        if self.stops.len() >= MOST_STOPS {
            return None;
        }
        let i = self.stops.iter().take_while(|s| s.at <= at).count();
        self.stops.insert(i, Stop { at, ink });
        Some(i)
    }
}

/// A gradient over a box, with the colours of a scheme.
#[derive(Debug, Clone)]
pub struct Ramp {
    /// Its colours in order.
    pub stops: Vec<(f64, Rgba)>,
    gradient: Gradient,
    area: Rect,
}

impl Ramp {
    /// `gradient` over `area`, turned by `turned` degrees with the shape it is on.
    /// `color` says what each ink is.
    #[must_use]
    pub fn new(gradient: &Gradient, area: Rect, turned: f64, color: impl Fn(&Ink) -> Rgba) -> Self {
        let mut stops: Vec<(f64, Rgba)> = gradient
            .stops
            .iter()
            .map(|s| (s.at, color(&s.ink)))
            .collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self {
            stops,
            gradient: Gradient {
                angle: gradient.angle + turned,
                ..gradient.duplicate()
            },
            area,
        }
    }

    /// The gradient, with its turn in its angle.
    #[must_use]
    pub const fn gradient(&self) -> &Gradient {
        &self.gradient
    }

    /// The box it is over.
    #[must_use]
    pub const fn area(&self) -> Rect {
        self.area
    }

    /// The colour at `t`, from 0 to 1.
    #[must_use]
    pub fn at(&self, t: f64) -> Rgba {
        let Some(next) = self.stops.iter().position(|s| s.0 >= t) else {
            return self.stops.last().map_or(Rgba::BLACK, |s| s.1);
        };
        if next == 0 {
            return self.stops[0].1;
        }
        let ((from, a), (to, b)) = (self.stops[next - 1], self.stops[next]);
        a.mixed(b, (t - from) / (to - from).max(1e-9))
    }

    /// The colour at a point of a board.
    #[must_use]
    pub fn color(&self, at: Point) -> Rgba {
        let (w, h) = (self.area.width().max(1e-9), self.area.height().max(1e-9));
        let share = ((at.x - self.area.x0) / w, (at.y - self.area.y0) / h);
        self.at(self.gradient.place(share, (w, h)))
    }
}

/// What a shape or a line is painted with.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Paint {
    /// Nothing.
    #[default]
    None,
    /// One colour.
    Flat(Ink),
    /// Several.
    Gradient(Gradient),
}

impl Paint {
    /// A copy of this paint.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        match self {
            Self::None => Self::None,
            Self::Flat(ink) => Self::Flat(ink.duplicate()),
            Self::Gradient(g) => Self::Gradient(g.duplicate()),
        }
    }

    /// Whether it paints anything.
    #[must_use]
    pub const fn is_some(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// Its colour, or the first of its gradient's.
    #[must_use]
    pub fn first(&self) -> Option<&Ink> {
        match self {
            Self::None => None,
            Self::Flat(ink) => Some(ink),
            Self::Gradient(g) => g.stops.first().map(|s| &s.ink),
        }
    }

    /// Every colour it has, to change one.
    pub fn inks_mut(&mut self) -> impl Iterator<Item = &mut Ink> {
        let (flat, stops) = match self {
            Self::None => (None, None),
            Self::Flat(ink) => (Some(ink), None),
            Self::Gradient(g) => (None, Some(g.stops.iter_mut().map(|s| &mut s.ink))),
        };
        flat.into_iter().chain(stops.into_iter().flatten())
    }
}

/// Where a line is painted, beside the outline it follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Side {
    /// Half on each side.
    #[default]
    Center,
    /// All of it inside of the shape.
    Inside,
    /// All of it outside.
    Outside,
}

/// The line round a shape or along a path.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    /// What it is painted with.
    pub paint: Paint,
    /// How wide it is.
    pub width: f64,
    /// How it ends.
    pub cap: Cap,
    /// How it turns.
    pub join: Join,
    /// Where it is, on a closed shape.
    pub side: Side,
    /// How long a dash is and how far the next one, or `None` for a whole line.
    pub dash: Option<(f64, f64)>,
    /// How far along the dashes start.
    pub offset: f64,
}

impl Stroke {
    /// A copy of this stroke.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            paint: self.paint.duplicate(),
            width: self.width,
            cap: self.cap,
            join: self.join,
            side: self.side,
            dash: self.dash,
            offset: self.offset,
        }
    }

    /// A round line of one colour.
    #[must_use]
    pub const fn new(ink: Ink, width: f64) -> Self {
        Self {
            paint: Paint::Flat(ink),
            width,
            cap: Cap::Round,
            join: Join::Round,
            side: Side::Center,
            dash: None,
            offset: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_is_read_as_it_is_written() {
        for text in ["#2E9BFF", "#2E9BFF80", "@azure", "@azure/50"] {
            assert_eq!(Ink::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(Rgba::parse("f00"), Some(Rgba::rgb(255, 0, 0)));
        assert_eq!(Rgba::parse("#12345"), None);
        assert_eq!(Ink::parse("@"), None);
        assert_eq!(Rgba::parse("#2E9BFF80").unwrap().byld(), "0x802E9BFF");
    }

    #[test]
    fn a_colour_goes_to_oklab_and_to_its_hue_and_back() {
        for hex in [
            "#2E9BFF", "#1BE67E", "#FFC02E", "#FF5169", "#A45CFF", "#777777",
        ] {
            let c = Rgba::parse(hex).unwrap();
            assert_eq!(Rgba::from_oklab(c.oklab(), 1.0), c);
            assert_eq!(Rgba::from_hsv(c.hsv(), 255), c);
        }
    }

    #[test]
    fn a_colour_that_is_not_there_gives_no_hue() {
        let blue = Rgba::parse("#2E9BFF").unwrap();
        let half = blue.mixed(Rgba::parse("#FF000000").unwrap(), 0.5);
        assert_eq!((half.r, half.g, half.b), (blue.r, blue.g, blue.b));
        assert_eq!(half.a, 128);
    }

    #[test]
    fn a_gradient_goes_as_the_engine_draws_it() {
        let ink = || Ink::Own(Rgba::BLACK);
        let mut g = Gradient::between(ink(), ink());
        let square = (10.0, 10.0);
        assert!((g.place((0.5, 0.25), square) - 0.25).abs() < 1e-9);
        g.angle = 0.0;
        assert!((g.place((0.75, 0.1), square) - 0.75).abs() < 1e-9);
        g.sweep = Sweep::Radial;
        assert!((g.place((1.0, 0.5), square) - 1.0).abs() < 1e-9);
        assert!((g.place((0.75, 0.5), (20.0, 10.0)) - 0.5).abs() < 1e-9);
        g.sweep = Sweep::Conic;
        assert!((g.place((0.5, 1.0), square) - 0.25).abs() < 1e-9);
    }
}
