//! Effects: what is done to a shape every time it is drawn and never to the shape
//! itself, so it can be changed or taken off a year later.
//!
//! Each kind is a row of one table, with its numbers. The panel, the file and the
//! motion between two poses all go by it, so a new effect is a row here and its arm
//! in [`Effect::apply`].

use kurbo::{Affine, BezPath, ParamCurve, PathEl, Point, Rect, Vec2};

use crate::eval::Piece;
use crate::geom::{self, Region};
use crate::shape::Sub;

/// The most numbers an effect has.
pub const MOST_FIELDS: usize = 6;

/// A number of an effect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Field {
    /// Its word in a file.
    pub key: &'static str,
    /// Its name for a person.
    pub name: &'static str,
    /// What it is when nobody says.
    pub usual: f64,
    /// The least and the most it may be.
    pub range: (f64, f64),
    /// What one step changes it by.
    pub step: f64,
}

const fn field(
    key: &'static str,
    name: &'static str,
    usual: f64,
    range: (f64, f64),
    step: f64,
) -> Field {
    Field {
        key,
        name,
        usual,
        range,
        step,
    }
}

/// The kinds of effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The same on the other side of a line.
    Mirror,
    /// Copies round a point.
    Around,
    /// Copies one after the other, each a little further, smaller or fainter: a
    /// wake.
    Trail,
    /// Copies in rows and columns.
    Grid,
    /// Corners made round.
    Round,
    /// The outline moved out or in.
    Grow,
    /// What touches made one, with its corners filled.
    Melt,
    /// Only a part of the line.
    Trim,
    /// A line that gets thinner at its ends.
    Taper,
    /// The line of a hand.
    Wobble,
    /// A wave along the line.
    Wave,
    /// Turned more the further out.
    Twist,
}

/// What there is to know of a kind.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    /// The kind.
    pub kind: Kind,
    /// Its word in a file.
    pub key: &'static str,
    /// Its name for a person.
    pub name: &'static str,
    /// What it does, in a few words.
    pub says: &'static str,
    /// Its numbers.
    pub fields: &'static [Field],
}

const FAR: (f64, f64) = (-100_000.0, 100_000.0);
const ANGLE: (f64, f64) = (-3600.0, 3600.0);

/// Every effect there is, in the order they are offered.
pub const SPECS: [Spec; 12] = [
    Spec {
        kind: Kind::Mirror,
        key: "mirror",
        name: "Mirror",
        says: "The same on the other side of a line",
        fields: &[
            field("x", "Line at X", 0.0, FAR, 1.0),
            field("y", "Line at Y", 0.0, FAR, 1.0),
            field("angle", "Angle", 90.0, ANGLE, 1.0),
        ],
    },
    Spec {
        kind: Kind::Around,
        key: "around",
        name: "Around",
        says: "Copies round a point",
        fields: &[
            field("count", "Copies", 6.0, (1.0, 360.0), 1.0),
            field("x", "Centre X", 0.0, FAR, 1.0),
            field("y", "Centre Y", 0.0, FAR, 1.0),
            field("sweep", "Sweep", 360.0, ANGLE, 1.0),
        ],
    },
    Spec {
        kind: Kind::Trail,
        key: "trail",
        name: "Trail",
        says: "Copies left behind, like the wake of a light",
        fields: &[
            field("count", "Copies", 8.0, (1.0, 200.0), 1.0),
            field("dx", "Across", 12.0, FAR, 1.0),
            field("dy", "Down", 0.0, FAR, 1.0),
            field("turn", "Turn", 0.0, ANGLE, 1.0),
            field("scale", "Size %", 92.0, (1.0, 400.0), 1.0),
            field("fade", "Fade %", 80.0, (0.0, 100.0), 1.0),
        ],
    },
    Spec {
        kind: Kind::Grid,
        key: "grid",
        name: "Grid",
        says: "Copies in rows and columns",
        fields: &[
            field("columns", "Columns", 3.0, (1.0, 60.0), 1.0),
            field("rows", "Rows", 3.0, (1.0, 60.0), 1.0),
            field("dx", "Across", 24.0, FAR, 1.0),
            field("dy", "Down", 24.0, FAR, 1.0),
            field("shift", "Shift rows", 0.0, FAR, 1.0),
        ],
    },
    Spec {
        kind: Kind::Round,
        key: "round",
        name: "Round corners",
        says: "Every corner made round",
        fields: &[field("radius", "Radius", 4.0, (0.0, 10_000.0), 0.5)],
    },
    Spec {
        kind: Kind::Grow,
        key: "grow",
        name: "Grow",
        says: "The outline moved out, or in below zero",
        fields: &[field("by", "By", 2.0, (-10_000.0, 10_000.0), 0.5)],
    },
    Spec {
        kind: Kind::Melt,
        key: "melt",
        name: "Melt",
        says: "What is close joins, like drops of one liquid",
        fields: &[field("radius", "Radius", 6.0, (0.0, 10_000.0), 0.5)],
    },
    Spec {
        kind: Kind::Trim,
        key: "trim",
        name: "Trim",
        says: "Only a part of the line: draw it on with a pose",
        fields: &[
            field("from", "From %", 0.0, (0.0, 100.0), 1.0),
            field("to", "To %", 100.0, (0.0, 100.0), 1.0),
            field("shift", "Shift %", 0.0, (-1000.0, 1000.0), 1.0),
        ],
    },
    Spec {
        kind: Kind::Taper,
        key: "taper",
        name: "Taper",
        says: "A line that gets thinner at its ends",
        fields: &[
            field("start", "Start %", 0.0, (0.0, 100.0), 1.0),
            field("end", "End %", 0.0, (0.0, 100.0), 1.0),
            field("full", "Full at %", 50.0, (0.0, 100.0), 1.0),
        ],
    },
    Spec {
        kind: Kind::Wobble,
        key: "wobble",
        name: "Hand",
        says: "The line of a hand and not of a ruler",
        fields: &[
            field("amount", "Amount", 2.0, (0.0, 1000.0), 0.5),
            field("size", "Every", 16.0, (0.5, 10_000.0), 1.0),
            field("seed", "Another", 1.0, (0.0, 9999.0), 1.0),
        ],
    },
    Spec {
        kind: Kind::Wave,
        key: "wave",
        name: "Wave",
        says: "A wave along the line",
        fields: &[
            field("height", "Height", 4.0, (-1000.0, 1000.0), 0.5),
            field("length", "Length", 20.0, (0.5, 10_000.0), 1.0),
            field("phase", "Phase", 0.0, ANGLE, 5.0),
        ],
    },
    Spec {
        kind: Kind::Twist,
        key: "twist",
        name: "Twist",
        says: "Turned more the further from the middle",
        fields: &[field("angle", "Angle", 45.0, ANGLE, 5.0)],
    },
];

impl Kind {
    /// What there is to know of it.
    #[must_use]
    pub fn spec(self) -> &'static Spec {
        // The table has a row for each, which a test holds it to.
        SPECS.iter().find(|s| s.kind == self).unwrap_or(&SPECS[0])
    }

    /// The one a file writes as `key`.
    #[must_use]
    pub fn named(key: &str) -> Option<Self> {
        SPECS.iter().find(|s| s.key == key).map(|s| s.kind)
    }
}

/// An effect of a shape, with its numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effect {
    /// Its kind.
    pub kind: Kind,
    /// Whether it is on.
    pub on: bool,
    /// Its numbers, in the order of its kind's fields.
    pub values: [f64; MOST_FIELDS],
}

impl Effect {
    /// One as it is when it is added, going by `at` where it has a place.
    #[must_use]
    pub fn new(kind: Kind, at: Point) -> Self {
        let mut values = [0.0; MOST_FIELDS];
        for (value, field) in values.iter_mut().zip(kind.spec().fields) {
            *value = match field.key {
                "x" => at.x,
                "y" => at.y,
                _ => field.usual,
            };
        }
        Self {
            kind,
            on: true,
            values,
        }
    }

    /// The number called `key`, or 0 when it has none.
    #[must_use]
    pub fn get(&self, key: &str) -> f64 {
        let place = self.kind.spec().fields.iter().position(|f| f.key == key);
        place.map_or(0.0, |i| self.values[i])
    }

    /// Sets the number called `key`, held to what it may be. Says whether there is
    /// one.
    pub fn set(&mut self, key: &str, value: f64) -> bool {
        let fields = self.kind.spec().fields;
        let Some(i) = fields.iter().position(|f| f.key == key) else {
            return false;
        };
        let (least, most) = fields[i].range;
        self.values[i] = value.clamp(least, most);
        true
    }

    /// Moves what of it is a place, as when the shape it is on moves.
    pub fn shift(&mut self, by: Vec2) {
        for (value, field) in self.values.iter_mut().zip(self.kind.spec().fields) {
            match field.key {
                "x" => *value += by.x,
                "y" => *value += by.y,
                _ => {}
            }
        }
    }

    /// Puts what of it is a place where `to` says.
    pub fn place(&mut self, to: impl Fn(Point) -> Point) {
        let fields = self.kind.spec().fields;
        let find = |key: &str| fields.iter().position(|f| f.key == key);
        if let (Some(x), Some(y)) = (find("x"), find("y")) {
            let p = to(Point::new(self.values[x], self.values[y]));
            (self.values[x], self.values[y]) = (p.x, p.y);
        }
    }

    /// Makes what of it is a length as much longer as the shape it is on got.
    pub fn grow(&mut self, by: f64) {
        for (value, field) in self.values.iter_mut().zip(self.kind.spec().fields) {
            let lengths = [
                "dx", "dy", "shift", "radius", "by", "amount", "size", "height", "length",
            ];
            let share = self.kind == Kind::Trim;
            if lengths.contains(&field.key) && !share {
                *value *= by;
            }
        }
    }

    /// `count` as a number of things.
    fn count(&self, key: &str) -> u32 {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "its field holds it to a few hundred"
        )]
        let n = self.get(key).round().max(1.0) as u32;
        n
    }

    /// Does it to `pieces`, whose shapes are drawn to `tolerance`.
    #[must_use]
    pub fn apply(&self, mut pieces: Vec<Piece>, tolerance: f64) -> Vec<Piece> {
        if !self.on {
            return pieces;
        }
        match self.kind {
            Kind::Mirror => {
                let at = Point::new(self.get("x"), self.get("y"));
                let flip = Affine::reflect(at, Vec2::from_angle(self.get("angle").to_radians()));
                copies(&pieces, &[(Affine::IDENTITY, 1.0), (flip, 1.0)])
            }
            Kind::Around => {
                let (n, at) = (
                    self.count("count"),
                    Point::new(self.get("x"), self.get("y")),
                );
                let sweep = self.get("sweep");
                // A whole turn ends where it starts, and a part of one has a copy
                // at each end.
                let whole = sweep.abs() % 360.0 < 1e-6;
                let gaps = f64::from(if whole { n } else { n.saturating_sub(1).max(1) });
                let ways: Vec<_> = (0..n)
                    .map(|i| f64::from(i) / gaps * sweep.to_radians())
                    .map(|a| (Affine::rotate_about(a, at), 1.0))
                    .collect();
                copies(&pieces, &ways)
            }
            Kind::Trail => {
                let middle = bounds_of(&pieces).map_or(Point::ZERO, |b| b.center());
                let step = Vec2::new(self.get("dx"), self.get("dy"));
                let (turn, size) = (self.get("turn").to_radians(), self.get("scale") / 100.0);
                let keep = self.get("fade") / 100.0;
                // The last of them is behind, and the shape itself in front.
                let ways: Vec<_> = (0..self.count("count"))
                    .rev()
                    .map(|i| {
                        let i = f64::from(i);
                        let way = Affine::translate(step * i)
                            * Affine::rotate_about(turn * i, middle)
                            * Affine::scale_about(size.powf(i), middle);
                        (way, keep.powf(i))
                    })
                    .collect();
                copies(&pieces, &ways)
            }
            Kind::Grid => {
                let (dx, dy, shift) = (self.get("dx"), self.get("dy"), self.get("shift"));
                let (columns, rows) = (self.count("columns"), self.count("rows"));
                let ways: Vec<_> = (0..rows)
                    .flat_map(|r| (0..columns).map(move |c| (f64::from(c), f64::from(r))))
                    .map(|(c, r)| Vec2::new(c * dx + (r % 2.0) * shift, r * dy))
                    .map(|by| (Affine::translate(by), 1.0))
                    .collect();
                copies(&pieces, &ways)
            }
            Kind::Round => {
                let radius = self.get("radius");
                each_path(&mut pieces, |path| rounded(path, radius));
                pieces
            }
            Kind::Grow => {
                let by = self.get("by");
                for piece in &mut pieces {
                    if by.abs() > 1e-9 {
                        let region = piece.region(tolerance).grown(by);
                        piece.becomes(&region);
                    }
                }
                pieces
            }
            Kind::Melt => melted(pieces, self.get("radius"), tolerance),
            Kind::Trim => {
                let share = |key| self.get(key) / 100.0;
                let (from, to, shift) = (share("from"), share("to"), share("shift"));
                each_path(&mut pieces, |path| trimmed(path, from, to, shift));
                pieces
            }
            Kind::Taper => {
                let share = |key| self.get(key) / 100.0;
                for piece in &mut pieces {
                    tapered(
                        piece,
                        share("start"),
                        share("end"),
                        share("full"),
                        tolerance,
                    );
                }
                pieces
            }
            Kind::Wobble => {
                let (amount, size) = (self.get("amount"), self.get("size"));
                let seed = self.get("seed");
                each_path(&mut pieces, |path| wobbly(path, amount, size, seed));
                pieces
            }
            Kind::Wave => {
                let (height, length) = (self.get("height"), self.get("length"));
                let phase = self.get("phase").to_radians();
                each_path(&mut pieces, |path| waved(path, height, length, phase));
                pieces
            }
            Kind::Twist => {
                let angle = self.get("angle").to_radians();
                if let Some(bounds) = bounds_of(&pieces) {
                    each_path(&mut pieces, |path| twisted(path, bounds, angle));
                }
                pieces
            }
        }
    }
}

/// The box all of `pieces` are in, by their paths.
fn bounds_of(pieces: &[Piece]) -> Option<Rect> {
    pieces
        .iter()
        .map(|p| geom::bounds(&p.path))
        .fold(None, geom::joined)
}

/// `pieces` once for each of `ways`, moved so and with so much of each.
fn copies(pieces: &[Piece], ways: &[(Affine, f64)]) -> Vec<Piece> {
    /// More than this is a hand that slipped, and would hold the window.
    const MOST: usize = 6000;
    ways.iter()
        .flat_map(|&(way, much)| pieces.iter().map(move |p| p.copied(way, much)))
        .take(MOST)
        .collect()
}

fn each_path(pieces: &mut [Piece], mut change: impl FnMut(&BezPath) -> BezPath) {
    for piece in pieces {
        piece.path = change(&piece.path);
    }
}

fn melted(pieces: Vec<Piece>, radius: f64, tolerance: f64) -> Vec<Piece> {
    let mut all = Region::empty(tolerance);
    for piece in &pieces {
        all = all.with(&piece.region(tolerance));
    }
    let Some(mut first) = pieces.into_iter().next() else {
        return Vec::new();
    };
    first.becomes(&all.melted(radius));
    vec![first]
}

/// `path` with its corners made round, between straight sides.
fn rounded(path: &BezPath, radius: f64) -> BezPath {
    let mut out = BezPath::new();
    for mut sub in Sub::all_of(path) {
        for knot in &mut sub.knots {
            knot.round = knot.round.max(radius);
        }
        sub.draw(&mut out);
    }
    out
}

/// The part of each line of `path` between two shares of its length, further along by
/// `shift`.
fn trimmed(path: &BezPath, from: f64, to: f64, shift: f64) -> BezPath {
    let (from, to) = (from.min(to), from.max(to));
    if to - from >= 1.0 - 1e-9 {
        return path.iter().collect();
    }
    let mut out = BezPath::new();
    if to - from <= 1e-9 {
        return out;
    }
    for sub in Sub::all_of(path) {
        let mut line = BezPath::new();
        sub.draw(&mut line);
        let start = (from + shift).rem_euclid(1.0);
        let end = start + (to - from);
        part(&line, start, end.min(1.0), true, &mut out);
        if end > 1.0 {
            // Round a closed line it is one part, and on an open one two.
            part(&line, 0.0, end - 1.0, !sub.closed, &mut out);
        }
    }
    out
}

/// Adds to `out` what of `line` is between two shares of its length.
fn part(line: &BezPath, from: f64, to: f64, moves: bool, out: &mut BezPath) {
    use kurbo::ParamCurveArclen;
    const FINE: f64 = 1e-3;
    let segments: Vec<_> = line.segments().map(|s| (s, s.arclen(FINE))).collect();
    let whole: f64 = segments.iter().map(|s| s.1).sum();
    let (from, to) = (from * whole, to * whole);
    let mut gone = 0.0;
    let mut moves = moves;
    for (segment, long) in segments {
        let (a, b) = ((from - gone).max(0.0), (to - gone).min(long));
        gone += long;
        if b - a <= 1e-9 {
            continue;
        }
        let place = |at: f64| {
            if at <= 0.0 {
                0.0
            } else if at >= long {
                1.0
            } else {
                segment.inv_arclen(at, FINE)
            }
        };
        let piece = segment.subsegment(place(a)..place(b));
        if moves {
            out.move_to(piece.start());
            moves = false;
        }
        out.push(piece.as_path_el());
    }
}

/// The stroke of `piece` as an outline that is as wide as `start` and `end` say at its
/// ends, and whole at `full` of the way.
fn tapered(piece: &mut Piece, start: f64, end: f64, full: f64, tolerance: f64) {
    let Some(stroke) = piece.stroke.take() else {
        return;
    };
    let half = stroke.width / 2.0;
    let wide = |t: f64| {
        let (from, t) = if t < full {
            (start, t / full.max(1e-6))
        } else {
            (end, (1.0 - t) / (1.0 - full).max(1e-6))
        };
        // A curve that is flat where it is whole.
        let ease = (t.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2).sin();
        half * (from + (1.0 - from) * ease)
    };
    let mut region = Region::empty(tolerance);
    for sub in Sub::all_of(&piece.path) {
        let mut line = BezPath::new();
        sub.draw(&mut line);
        let long = geom::length(&line);
        let steps = geom::walk(&line, (long / 160.0).max(tolerance * 4.0));
        let n = steps.len();
        if n < 2 {
            continue;
        }
        #[allow(clippy::cast_precision_loss, reason = "a few hundred at most")]
        let share = |i: usize| i as f64 / (n - 1) as f64;
        let mut left = Vec::with_capacity(n);
        let mut right = Vec::with_capacity(n);
        for (i, (at, way)) in steps.iter().enumerate() {
            let out = Vec2::new(-way.y, way.x) * wide(share(i));
            left.push(*at + out);
            right.push(*at - out);
        }
        let mut outline = BezPath::new();
        for (i, p) in left.iter().chain(right.iter().rev()).enumerate() {
            if i == 0 {
                outline.move_to(*p);
            } else {
                outline.line_to(*p);
            }
        }
        outline.close_path();
        region = region.with(&Region::of(&outline, geom::Winding::NonZero, tolerance));
        if stroke.cap == geom::Cap::Round {
            for i in [0, n - 1] {
                let dot = kurbo::Circle::new(steps[i].0, wide(share(i)));
                if dot.radius > tolerance {
                    let dot = kurbo::Shape::to_path(&dot, tolerance);
                    region = region.with(&Region::of(&dot, geom::Winding::NonZero, tolerance));
                }
            }
        }
    }
    piece.path = region.path();
    piece.winding = geom::Winding::NonZero;
    piece.fill = stroke.paint;
}

/// A number from -1 to 1 that is always the same for the same `i` and `seed`.
fn chance(i: i64, seed: f64) -> f64 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a seed is under ten thousand"
    )]
    let mut x = i.wrapping_mul(-0x61C8_8646_80B5_83EB) ^ (seed * 7919.0) as i64;
    x = (x ^ (x >> 30)).wrapping_mul(-0x40A7_B892_E31B_1A47);
    x ^= x >> 27;
    #[allow(clippy::cast_precision_loss, reason = "held to a million")]
    let share = x.rem_euclid(2_000_001) as f64;
    share / 1_000_000.0 - 1.0
}

/// A smooth run of [`chance`] at `t`.
fn drift(t: f64, seed: f64) -> f64 {
    let i = t.floor();
    #[allow(clippy::cast_possible_truncation, reason = "steps along a line")]
    let at = i as i64;
    let f = t - i;
    let f = f * f * (3.0 - 2.0 * f);
    chance(at, seed) * (1.0 - f) + chance(at + 1, seed) * f
}

/// `path` as points along it moved by what `by` says of how far along each is, and
/// curves through them.
fn displaced(path: &BezPath, step: f64, by: impl Fn(f64, f64) -> Vec2) -> BezPath {
    let mut out = BezPath::new();
    for sub in Sub::all_of(path) {
        let mut line = BezPath::new();
        sub.draw(&mut line);
        let long = geom::length(&line);
        if long <= 0.0 {
            continue;
        }
        let step = long / (long / step).round().clamp(4.0, 2000.0);
        let mut points = Vec::new();
        let mut along = 0.0;
        for (at, way) in geom::walk(&line, step * (1.0 - 1e-9)) {
            let off = by(along, long);
            points.push(at + way * off.x + Vec2::new(-way.y, way.x) * off.y);
            along += step;
        }
        if sub.closed {
            points.pop();
        }
        through(&points, sub.closed, &mut out);
    }
    out
}

/// Adds a smooth curve through `points`.
pub(crate) fn through(points: &[Point], closed: bool, out: &mut BezPath) {
    let n = points.len();
    if n < 2 {
        return;
    }
    let at = |i: usize, back: usize| {
        // The point `back` before the one `i` is, counted from 1.
        let i = i + 1;
        if closed {
            points[(i + n - back) % n]
        } else {
            points[i.saturating_sub(back).min(n - 1)]
        }
    };
    out.move_to(points[0]);
    for i in 0..if closed { n } else { n - 1 } {
        let (a, b, c) = (at(i, 2), at(i, 1), at(i + 1, 1));
        let d = at(i + 2, 1);
        out.curve_to(b + (c - a) / 6.0, c - (d - b) / 6.0, c);
    }
    if closed {
        out.close_path();
    }
}

fn wobbly(path: &BezPath, amount: f64, size: f64, seed: f64) -> BezPath {
    if amount <= 0.0 {
        return path.iter().collect();
    }
    displaced(path, size / 3.0, |along, long| {
        // The last stretch goes back to where the first starts, so a closed line
        // meets itself.
        let t = along / size;
        let turns = (long / size).max(1.0);
        let back = (along / long).powi(6);
        let one = |s: f64| drift(t, s) * (1.0 - back) + drift(t - turns, s) * back;
        Vec2::new(one(seed) * 0.6, one(seed + 0.5)) * amount
    })
}

fn waved(path: &BezPath, height: f64, length: f64, phase: f64) -> BezPath {
    displaced(path, length / 8.0, |along, long| {
        // As many whole waves as the line has room for.
        let waves = (long / length).round().max(1.0);
        let turn = along / long * waves * std::f64::consts::TAU + phase;
        Vec2::new(0.0, turn.sin() * height)
    })
}

fn twisted(path: &BezPath, bounds: Rect, angle: f64) -> BezPath {
    let middle = bounds.center();
    let far = (bounds.width().hypot(bounds.height()) / 2.0).max(1e-9);
    let turn = |p: Point| {
        let share = p.distance(middle) / far;
        Affine::rotate_about(angle * share, middle) * p
    };
    // A straight side bends, so it is cut before it is turned.
    let mut fine = BezPath::new();
    let mut last = Point::ZERO;
    for el in path.iter() {
        let segment = match el {
            PathEl::LineTo(p) => Some(kurbo::PathSeg::Line(kurbo::Line::new(last, p))),
            PathEl::QuadTo(c, p) => Some(kurbo::PathSeg::Quad(kurbo::QuadBez::new(last, c, p))),
            PathEl::CurveTo(a, b, p) => {
                Some(kurbo::PathSeg::Cubic(kurbo::CubicBez::new(last, a, b, p)))
            }
            PathEl::MoveTo(_) | PathEl::ClosePath => None,
        };
        if let Some(segment) = segment {
            const CUTS: u32 = 6;
            for i in 0..CUTS {
                let share = |i: u32| f64::from(i) / f64::from(CUTS);
                let cut = segment.subsegment(share(i)..share(i + 1)).to_cubic();
                fine.curve_to(cut.p1, cut.p2, cut.p3);
            }
        } else {
            fine.push(el);
        }
        last = el.end_point().unwrap_or(last);
    }
    fine.iter()
        .map(|el| match el {
            PathEl::MoveTo(p) => PathEl::MoveTo(turn(p)),
            PathEl::LineTo(p) => PathEl::LineTo(turn(p)),
            PathEl::QuadTo(a, p) => PathEl::QuadTo(turn(a), turn(p)),
            PathEl::CurveTo(a, b, p) => PathEl::CurveTo(turn(a), turn(b), turn(p)),
            PathEl::ClosePath => PathEl::ClosePath,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{Cap, Join, Winding};
    use crate::paint::{Ink, Paint, Rgba, Stroke};
    use kurbo::Shape as _;

    fn square() -> Piece {
        Piece::new(
            1,
            Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.1),
            Paint::Flat(Ink::Own(Rgba::BLACK)),
        )
    }

    fn line() -> Piece {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((100.0, 0.0));
        let mut piece = Piece::new(1, path, Paint::None);
        piece.stroke = Some(Stroke {
            cap: Cap::Butt,
            join: Join::Round,
            ..Stroke::new(Ink::Own(Rgba::BLACK), 4.0)
        });
        piece
    }

    fn with(kind: Kind, set: &[(&str, f64)]) -> Effect {
        let mut effect = Effect::new(kind, Point::ZERO);
        for (key, value) in set {
            assert!(effect.set(key, *value), "{key}");
        }
        effect
    }

    #[test]
    fn every_kind_has_its_row() {
        for spec in &SPECS {
            assert_eq!(spec.kind.spec().key, spec.key);
            assert_eq!(Kind::named(spec.key), Some(spec.kind));
            assert!(spec.fields.len() <= MOST_FIELDS);
        }
    }

    #[test]
    fn copies_are_where_they_are_said_to_be() {
        let at = |pieces: &[Piece], i: usize| pieces[i].path.bounding_box().center();
        let around = with(Kind::Around, &[("count", 4.0), ("x", 20.0), ("y", 5.0)]);
        let pieces = around.apply(vec![square()], 0.01);
        assert_eq!(pieces.len(), 4);
        assert!(at(&pieces, 2).distance(Point::new(35.0, 5.0)) < 1e-6);
        let mirror = with(Kind::Mirror, &[("x", 20.0), ("angle", 90.0)]);
        assert!(at(&mirror.apply(vec![square()], 0.01), 1).distance(Point::new(35.0, 5.0)) < 1e-6);
        let grid = with(Kind::Grid, &[("columns", 2.0), ("rows", 3.0), ("dx", 12.0)]);
        assert_eq!(grid.apply(vec![square()], 0.01).len(), 6);
    }

    #[test]
    fn a_trail_fades_behind_the_shape() {
        let trail = with(Kind::Trail, &[("count", 3.0), ("dx", 5.0), ("fade", 50.0)]);
        let pieces = trail.apply(vec![square()], 0.01);
        let much: Vec<f64> = pieces.iter().map(|p| p.opacity).collect();
        assert_eq!(much, [0.25, 0.5, 1.0]);
    }

    #[test]
    fn a_part_of_a_line_is_as_long_as_it_says() {
        let trim = with(Kind::Trim, &[("from", 25.0), ("to", 75.0)]);
        let path = &trim.apply(vec![line()], 0.01)[0].path;
        assert!((geom::length(path) - 50.0).abs() < 0.01);
        assert!((path.bounding_box().x0 - 25.0).abs() < 0.01);
        // Past the end it goes on from the start, and round a closed line it is one.
        let trim = with(Kind::Trim, &[("to", 50.0), ("shift", 75.0)]);
        let path = &trim.apply(vec![square()], 0.01)[0].path;
        assert!((geom::length(path) - 20.0).abs() < 0.01);
        let moves = path
            .elements()
            .iter()
            .filter(|e| matches!(e, PathEl::MoveTo(_)));
        assert_eq!(moves.count(), 1);
        let none = with(Kind::Trim, &[("to", 0.0)]);
        assert!(none.apply(vec![line()], 0.01)[0].path.is_empty());
    }

    #[test]
    fn a_line_that_tapers_is_whole_where_it_says() {
        let taper = with(Kind::Taper, &[("full", 100.0)]);
        let piece = &taper.apply(vec![line()], 0.01)[0];
        assert!(piece.stroke.is_none() && piece.fill.is_some());
        let inside =
            |x: f64, y: f64| geom::contains(&piece.path, Winding::NonZero, Point::new(x, y));
        assert!(inside(99.0, 1.8) && !inside(5.0, 1.0) && inside(5.0, 0.05));
    }

    #[test]
    fn a_hand_that_is_asked_twice_draws_the_same_and_closes_what_was_closed() {
        let hand = with(Kind::Wobble, &[("amount", 1.0), ("size", 3.0)]);
        let one = hand.apply(vec![square()], 0.01);
        let two = hand.apply(vec![square()], 0.01);
        assert_eq!(one[0].path, two[0].path);
        assert!(matches!(
            one[0].path.elements().last(),
            Some(PathEl::ClosePath)
        ));
        let area = one[0].region(0.01).area();
        assert!((60.0..140.0).contains(&area), "{area}");
    }

    #[test]
    fn a_wave_goes_as_high_as_it_says() {
        let wave = with(Kind::Wave, &[("height", 5.0), ("length", 25.0)]);
        let bounds = wave.apply(vec![line()], 0.01)[0].path.bounding_box();
        assert!(
            (bounds.y1 - 5.0).abs() < 0.3 && (bounds.y0 + 5.0).abs() < 0.3,
            "{bounds:?}"
        );
    }

    #[test]
    fn growing_and_melting_leave_one_outline() {
        let two = with(Kind::Grid, &[("columns", 2.0), ("rows", 1.0), ("dx", 11.0)]);
        let melt = with(Kind::Melt, &[("radius", 1.0)]);
        let pieces = melt.apply(two.apply(vec![square()], 0.01), 0.01);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].region(0.01).parts(0.1).0, 1);
        let grow = with(Kind::Grow, &[("by", -1.0)]);
        assert!((grow.apply(vec![square()], 0.01)[0].region(0.01).area() - 64.0).abs() < 0.1);
    }

    #[test]
    fn a_twist_leaves_the_middle_and_turns_the_rest() {
        let twist = with(Kind::Twist, &[("angle", 90.0)]);
        let path = &twist.apply(vec![square()], 0.01)[0].path;
        // The corner at the top left goes a quarter of a turn, to the top right.
        let start = path.elements()[0].end_point().unwrap();
        assert!(start.distance(Point::new(10.0, 0.0)) < 1e-6, "{start:?}");
    }
}
