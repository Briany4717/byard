//! The shapes a drawing is made of, and the curves each one is.
//!
//! A shape stays what it was drawn as: a box has a radius to change and is not
//! eight curves. The ones Byard draws by itself (`rect`, `circle`, `ngon`) mean
//! here what they mean on a `Canvas`.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use kurbo::{Affine, Arc, BezPath, Ellipse, PathEl, Point, Rect, Shape as _, Vec2};

use crate::geom::Winding;

/// How the two handles of a knot go together when one is moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Tie {
    /// Each on its own.
    #[default]
    Corner,
    /// Along one line, each as long as it is.
    Smooth,
    /// Along one line and as long as each other.
    Even,
}

/// A point of a path and its two handles.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Knot {
    /// Where it is.
    pub at: Point,
    /// Where the handle before it is, from it. Zero when it has none.
    pub before: Vec2,
    /// Where the handle after it is.
    pub after: Vec2,
    /// How the two go together.
    pub tie: Tie,
    /// How round the corner is, between two straight sides.
    pub round: f64,
}

impl Knot {
    /// A corner with no handles.
    #[must_use]
    pub fn corner(at: Point) -> Self {
        Self {
            at,
            ..Self::default()
        }
    }

    /// A smooth one whose handles go `way` and back from it.
    #[must_use]
    pub fn smooth(at: Point, way: Vec2) -> Self {
        Self {
            at,
            before: -way,
            after: way,
            tie: Tie::Even,
            round: 0.0,
        }
    }

    /// It moved, turned or grown by `by`.
    #[must_use]
    pub fn mapped(self, by: Affine) -> Self {
        let at = by * self.at;
        Self {
            at,
            before: by * (self.at + self.before) - at,
            after: by * (self.at + self.after) - at,
            round: self.round * by.determinant().abs().sqrt(),
            ..self
        }
    }
}

/// Points joined one after the other.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sub {
    /// The points.
    pub knots: Vec<Knot>,
    /// Whether the last is joined to the first.
    pub closed: bool,
}

impl Sub {
    /// How many sides it has.
    #[must_use]
    pub fn sides(&self) -> usize {
        self.knots.len().saturating_sub(usize::from(!self.closed))
    }

    /// The knot at `i`, which goes round.
    #[must_use]
    pub fn knot(&self, i: usize) -> Option<&Knot> {
        self.knots.get(i % self.knots.len().max(1))
    }

    /// The curve from knot `i` to the next.
    #[must_use]
    pub fn side(&self, i: usize) -> Option<kurbo::PathSeg> {
        if i >= self.sides() {
            return None;
        }
        let (a, b) = (self.knot(i)?, self.knot(i + 1)?);
        Some(if a.after == Vec2::ZERO && b.before == Vec2::ZERO {
            kurbo::PathSeg::Line(kurbo::Line::new(a.at, b.at))
        } else {
            kurbo::PathSeg::Cubic(kurbo::CubicBez::new(
                a.at,
                a.at + a.after,
                b.at + b.before,
                b.at,
            ))
        })
    }

    /// Adds its curves to `path`, its round corners included.
    pub fn draw(&self, path: &mut BezPath) {
        let n = self.knots.len();
        let Some(first) = self.knots.first() else {
            return;
        };
        if n == 1 {
            path.move_to(first.at);
            path.line_to(first.at);
            return;
        }
        // Where the round of knot `i` starts and ends, when it has one.
        let rounded = |i: usize| {
            let k = self.knots[i];
            let inner = self.closed || (i > 0 && i < n - 1);
            let straight = k.before == Vec2::ZERO && k.after == Vec2::ZERO;
            if !inner || !straight || k.round <= 0.0 {
                return None;
            }
            let (p, q) = (self.knots[(i + n - 1) % n], self.knots[(i + 1) % n]);
            let own = p.after == Vec2::ZERO && q.before == Vec2::ZERO;
            own.then(|| round_corner(p.at, k.at, q.at, k.round))
                .flatten()
        };
        let start = rounded(0).map_or(first.at, |c| c.1);
        path.move_to(start);
        let sides = self.sides();
        for i in 0..sides {
            let to = (i + 1) % n;
            let (a, b) = (self.knots[i], self.knots[to]);
            if let Some((enter, leave, one, two)) = rounded(to).map(|c| (c.0, c.1, c.2, c.3)) {
                path.line_to(enter);
                path.curve_to(one, two, leave);
            } else if a.after == Vec2::ZERO && b.before == Vec2::ZERO {
                if !(self.closed && i + 1 == sides) {
                    path.line_to(b.at);
                }
            } else {
                path.curve_to(a.at + a.after, b.at + b.before, b.at);
            }
        }
        if self.closed {
            path.close_path();
        }
    }

    /// The subpaths of a path of curves, with a knot at each of its points.
    #[must_use]
    pub fn all_of(path: &BezPath) -> Vec<Self> {
        let mut subs: Vec<Self> = Vec::new();
        let near = |a: Point, b: Point| a.distance_squared(b) < 1e-12;
        for el in path.elements() {
            match *el {
                PathEl::MoveTo(p) => subs.push(Self {
                    knots: vec![Knot::corner(p)],
                    closed: false,
                }),
                PathEl::ClosePath => {
                    if let Some(sub) = subs.last_mut() {
                        sub.close();
                    }
                }
                _ => {
                    // What comes after a close with no move starts where it did.
                    let from = subs
                        .last()
                        .filter(|s| s.closed)
                        .and_then(|s| s.knots.first());
                    if let Some(&k) = from {
                        subs.push(Self {
                            knots: vec![Knot::corner(k.at)],
                            closed: false,
                        });
                    }
                    let Some(last) = subs.last_mut().and_then(|s| s.knots.last_mut()) else {
                        continue;
                    };
                    let from = last.at;
                    let (out, back, to) = match *el {
                        PathEl::QuadTo(c, p) => {
                            ((c - from) * (2.0 / 3.0), (c - p) * (2.0 / 3.0), p)
                        }
                        PathEl::CurveTo(a, b, p) => (a - from, b - p, p),
                        PathEl::LineTo(p) => (Vec2::ZERO, Vec2::ZERO, p),
                        PathEl::MoveTo(_) | PathEl::ClosePath => continue,
                    };
                    last.after = out;
                    let mut knot = Knot::corner(to);
                    knot.before = back;
                    if let Some(sub) = subs.last_mut() {
                        sub.knots.push(knot);
                    }
                }
            }
        }
        subs.retain(|s| s.knots.len() > 1);
        for sub in &mut subs {
            // One that ends where it started is closed all the same.
            let ends = sub.knots.first().zip(sub.knots.last());
            if !sub.closed && sub.knots.len() > 3 && ends.is_some_and(|(a, b)| near(a.at, b.at)) {
                sub.close();
            }
            for knot in &mut sub.knots {
                knot.tie = tie_of(knot);
            }
        }
        subs
    }

    /// Joins the last knot to the first, and makes one of them when they are at
    /// one place.
    pub fn close(&mut self) {
        self.closed = true;
        if self.knots.len() < 3 {
            return;
        }
        let ends = self.knots.first().zip(self.knots.last());
        if ends.is_some_and(|(a, b)| a.at.distance_squared(b.at) < 1e-12) {
            if let Some(last) = self.knots.pop() {
                if let Some(first) = self.knots.first_mut() {
                    first.before = last.before;
                }
            }
        }
    }

    /// The same drawn from its end to its start.
    pub fn reverse(&mut self) {
        self.knots.reverse();
        for knot in &mut self.knots {
            std::mem::swap(&mut knot.before, &mut knot.after);
        }
    }
}

/// How the handles of a knot that was read go together.
fn tie_of(knot: &Knot) -> Tie {
    let (a, b) = (knot.before, knot.after);
    let (la, lb) = (a.hypot(), b.hypot());
    if la < 1e-9 || lb < 1e-9 || a.dot(b) / (la * lb) > -0.9998 {
        Tie::Corner
    } else if (la - lb).abs() < 1e-3 * la.max(lb) {
        Tie::Even
    } else {
        Tie::Smooth
    }
}

/// Where a round of `radius` at the corner `at` starts and ends, and its handles.
fn round_corner(
    before: Point,
    at: Point,
    after: Point,
    radius: f64,
) -> Option<(Point, Point, Point, Point)> {
    let (a, b) = (before - at, after - at);
    let (la, lb) = (a.hypot(), b.hypot());
    if la < 1e-9 || lb < 1e-9 {
        return None;
    }
    let (u, v) = (a / la, b / lb);
    let half = u.dot(v).clamp(-1.0, 1.0).acos() / 2.0;
    if half < 1e-3 || (FRAC_PI_2 - half) < 1e-3 {
        return None;
    }
    // As much as half of each side has room for.
    let reach = (radius / half.tan()).min(la / 2.0).min(lb / 2.0);
    let radius = reach * half.tan();
    let turn = PI - 2.0 * half;
    let handle = 4.0 / 3.0 * (turn / 4.0).tan() * radius;
    let (from, to) = (at + u * reach, at + v * reach);
    Some((from, to, from - u * handle, to - v * handle))
}

/// The face a text is set in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Face {
    /// Mona Sans, the one Byard's identity reads in.
    #[default]
    Sans,
    /// Geist Mono, its one for code.
    Mono,
}

/// Which part of a text its place is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Align {
    /// Its start.
    #[default]
    Start,
    /// Its middle.
    Center,
    /// Its end.
    End,
}

/// A line of text, or several.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    /// Where its first line stands: the start, the middle or the end of its foot.
    pub at: Point,
    /// What it says.
    pub text: String,
    /// How large it is.
    pub size: f64,
    /// How heavy, from 200 to 900.
    pub weight: f64,
    /// In which face.
    pub face: Face,
    /// What of it is at its place.
    pub align: Align,
}

/// A shape with its numbers, in the board's own units.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// A box, with a radius for each corner from the top left, clockwise.
    Rect {
        /// Where it is.
        rect: Rect,
        /// Its corners.
        radii: [f64; 4],
        /// How square its corners are, from a circle's at 0 to a softer one at 1.
        smooth: f64,
    },
    /// A round, whole or a part of one.
    Ellipse {
        /// Its centre.
        center: Point,
        /// How far it goes each way.
        radii: Vec2,
        /// Where it starts, in degrees from the right, clockwise.
        start: f64,
        /// How far round it goes, 360 for all of it.
        sweep: f64,
        /// How much of it is missing in the middle, from 0 to 1.
        hole: f64,
    },
    /// A polygon, a star or a flower: Byard's `ngon`.
    Ngon {
        /// Its centre.
        center: Point,
        /// How far its points are.
        radius: f64,
        /// How many it has.
        n: u32,
        /// How round they are.
        corner: f64,
        /// How far in it goes between two points, 1 for a polygon.
        inner: f64,
        /// How round it is there.
        notch: f64,
    },
    /// A round with waves: the form of Byard's mark.
    Lobes {
        /// Its centre.
        center: Point,
        /// How far it is, half way up a wave.
        radius: f64,
        /// How many waves.
        n: u32,
        /// How deep they are, as a share of the radius.
        depth: f64,
    },
    /// A round with one tight corner, up at its right when nothing turns it.
    Tear {
        /// Its centre.
        center: Point,
        /// How far it goes.
        radius: f64,
        /// How round the tight corner is, as a share of the radius.
        tip: f64,
    },
    /// Any line or outline.
    Path {
        /// Its parts.
        subs: Vec<Sub>,
        /// How the parts that overlap are filled.
        winding: Winding,
    },
    /// Letters.
    Text(Text),
}

impl Shape {
    /// The name of its kind, which is the word a file has for it.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Rect { .. } => "rect",
            Self::Ellipse { .. } => "ellipse",
            Self::Ngon { .. } => "ngon",
            Self::Lobes { .. } => "lobes",
            Self::Tear { .. } => "tear",
            Self::Path { .. } => "path",
            Self::Text(_) => "text",
        }
    }

    /// Its curves. A text's come from its letters ([`crate::letters`]), so here it
    /// has none.
    #[must_use]
    pub fn path(&self) -> BezPath {
        match self {
            Self::Rect {
                rect,
                radii,
                smooth,
            } => rounded(*rect, *radii, *smooth),
            Self::Ellipse {
                center,
                radii,
                start,
                sweep,
                hole,
            } => ellipse(*center, *radii, *start, *sweep, *hole),
            Self::Ngon {
                center,
                radius,
                n,
                corner,
                inner,
                notch,
            } => ngon(*center, *radius, *n, *corner, *inner, *notch),
            Self::Lobes {
                center,
                radius,
                n,
                depth,
            } => lobes(*center, *radius, *n, *depth),
            Self::Tear {
                center,
                radius,
                tip,
            } => {
                let r = *radius;
                let square = Rect::from_center_size(*center, (2.0 * r, 2.0 * r));
                continuous(square, [r, r * tip, r, r])
            }
            Self::Path { subs, .. } => {
                let mut path = BezPath::new();
                for sub in subs {
                    sub.draw(&mut path);
                }
                path
            }
            Self::Text(_) => BezPath::new(),
        }
    }

    /// The box round it, but for a text's.
    #[must_use]
    pub fn path_bounds(&self) -> Rect {
        crate::geom::bounds(&self.path()).unwrap_or(Rect::ZERO)
    }

    /// How the parts of it that overlap are filled.
    #[must_use]
    pub const fn winding(&self) -> Winding {
        match self {
            Self::Path { winding, .. } => *winding,
            Self::Ellipse { .. } => Winding::EvenOdd,
            _ => Winding::NonZero,
        }
    }

    /// Whether it is a line with two ends, which has no inside of its own.
    #[must_use]
    pub fn is_open(&self) -> bool {
        match self {
            Self::Path { subs, .. } => subs.iter().any(|s| !s.closed),
            Self::Ellipse { sweep, hole, .. } => sweep.abs() < 360.0 && *hole <= 0.0,
            _ => false,
        }
    }

    /// It in the box `to` when it was in `from`, or moved there.
    pub fn fit_to(&mut self, from: Rect, to: Rect) {
        let ratio = |a: f64, b: f64| if a.abs() > 1e-9 { b / a } else { 1.0 };
        let (sx, sy) = (
            ratio(from.width(), to.width()),
            ratio(from.height(), to.height()),
        );
        let map = Affine::translate(to.origin().to_vec2())
            * Affine::scale_non_uniform(sx, sy)
            * Affine::translate(-from.origin().to_vec2());
        // What is as wide as it is high grows by the side that grew least.
        let even = sx.abs().min(sy.abs());
        let even = if from.width() < 1e-9 || from.height() < 1e-9 {
            sx.abs().max(sy.abs())
        } else {
            even
        };
        match self {
            Self::Rect { rect, radii, .. } => {
                let (a, b) = (map * rect.origin(), map * Point::new(rect.x1, rect.y1));
                *rect = Rect::from_points(a, b);
                if sx < 0.0 {
                    radii.swap(0, 1);
                    radii.swap(2, 3);
                }
                if sy < 0.0 {
                    radii.swap(0, 3);
                    radii.swap(1, 2);
                }
            }
            Self::Ellipse {
                center,
                radii,
                start,
                sweep,
                ..
            } => {
                *center = map * *center;
                *radii = Vec2::new(radii.x * sx.abs(), radii.y * sy.abs());
                if sweep.abs() < 360.0 && sx * sy < 0.0 {
                    let end = *start + *sweep;
                    *start = if sx < 0.0 { 180.0 - end } else { -end }.rem_euclid(360.0);
                }
            }
            Self::Ngon {
                center,
                radius,
                corner,
                notch,
                ..
            } => {
                *center = map * *center;
                *radius *= even;
                *corner *= even;
                *notch *= even;
            }
            Self::Lobes { center, radius, .. } | Self::Tear { center, radius, .. } => {
                *center = map * *center;
                *radius *= even;
            }
            Self::Path { subs, .. } => {
                for knot in subs.iter_mut().flat_map(|s| &mut s.knots) {
                    let round = knot.round;
                    *knot = Knot {
                        round,
                        ..knot.mapped(map)
                    };
                }
            }
            Self::Text(text) => {
                text.at = map * text.at;
                text.size *= sy.abs();
            }
        }
    }

    /// Moves it.
    pub fn shift(&mut self, by: Vec2) {
        match self {
            Self::Rect { rect, .. } => *rect = *rect + by,
            Self::Ellipse { center, .. }
            | Self::Ngon { center, .. }
            | Self::Lobes { center, .. }
            | Self::Tear { center, .. } => *center += by,
            Self::Path { subs, .. } => {
                for knot in subs.iter_mut().flat_map(|s| &mut s.knots) {
                    knot.at += by;
                }
            }
            Self::Text(text) => text.at += by,
        }
    }
}

/// A box whose corners are each a curve. At `smooth` 0 it is a circle's, and more
/// makes it the softer one the engine draws (RFC-0031 §S3).
#[must_use]
pub fn rounded(rect: Rect, radii: [f64; 4], smooth: f64) -> BezPath {
    let rect = rect.abs();
    let most = rect.width().min(rect.height()) / 2.0;
    let radii = radii.map(|r| r.clamp(0.0, most));
    // The curve goes through where |x|^n + |y|^n = 1 does at its middle.
    let n = 2.0 + 4.0 * smooth.clamp(0.0, 1.0);
    let deep = 1.0 - 2.0_f64.powf(-1.0 / n);
    let handle = (4.0 - 8.0 * deep) / 3.0;
    corners(rect, radii, |r| (r, r * (1.0 - handle)))
}

/// A box with corners that start before their round does, as Byard Icons have them
/// (RFC-0091 §1).
#[must_use]
pub fn continuous(rect: Rect, radii: [f64; 4]) -> BezPath {
    let rect = rect.abs();
    let most = rect.width().min(rect.height()) / 2.0;
    let radii = radii.map(|r| r.clamp(0.0, most));
    corners(rect, radii, |r| {
        let reach = (1.25 * r).min(most);
        (reach, (8.0 * 0.2929 * r - reach) / 3.0)
    })
}

/// A box with, for each radius, how far from the corner its curve starts and how far
/// from it the handles are.
fn corners(rect: Rect, radii: [f64; 4], curve: impl Fn(f64) -> (f64, f64)) -> BezPath {
    let Rect { x0, y0, x1, y1 } = rect;
    let ways = [
        (Point::new(x0, y0), Vec2::new(0.0, 1.0), Vec2::new(1.0, 0.0)),
        (
            Point::new(x1, y0),
            Vec2::new(-1.0, 0.0),
            Vec2::new(0.0, 1.0),
        ),
        (
            Point::new(x1, y1),
            Vec2::new(0.0, -1.0),
            Vec2::new(-1.0, 0.0),
        ),
        (
            Point::new(x0, y1),
            Vec2::new(1.0, 0.0),
            Vec2::new(0.0, -1.0),
        ),
    ];
    let mut path = BezPath::new();
    for (i, ((at, enter, leave), radius)) in ways.into_iter().zip(radii).enumerate() {
        let (reach, handle) = curve(radius);
        if i == 0 {
            path.move_to(at + enter * reach);
        } else {
            path.line_to(at + enter * reach);
        }
        if radius > 0.0 {
            path.curve_to(at + enter * handle, at + leave * handle, at + leave * reach);
        }
    }
    path.close_path();
    path
}

fn ellipse(center: Point, radii: Vec2, start: f64, sweep: f64, hole: f64) -> BezPath {
    let hole = hole.clamp(0.0, 1.0);
    let fine = 1e-3 * radii.x.max(radii.y).max(1.0) * 0.1;
    if sweep.abs() >= 360.0 {
        let mut path = Ellipse::new(center, radii, 0.0).to_path(fine);
        if hole > 0.0 {
            path.extend(Ellipse::new(center, radii * hole, 0.0).to_path(fine));
        }
        return path;
    }
    let (from, turn) = (start.to_radians(), sweep.to_radians());
    let mut path = BezPath::from_vec(
        Arc::new(center, radii, from, turn, 0.0)
            .path_elements(fine)
            .collect(),
    );
    if hole > 0.0 {
        // The part of a ring: back along the inner side.
        let back = Arc::new(center, radii * hole, from + turn, -turn, 0.0);
        for (i, el) in back.path_elements(fine).enumerate() {
            match el {
                PathEl::MoveTo(p) if i == 0 => path.line_to(p),
                other => path.push(other),
            }
        }
        path.close_path();
    }
    path
}

/// The outline of the engine's `ngon` (`canvas_shape.wgsl`): a sharp one smaller by
/// `corner`, with its edge moved out by as much, and its notches rounded.
fn ngon(center: Point, radius: f64, n: u32, corner: f64, inner: f64, notch: f64) -> BezPath {
    let radius = radius.max(0.0);
    let corner = corner.clamp(0.0, radius);
    let n = n.max(3);
    let half = PI / f64::from(n);
    let far = radius - corner;
    let near = far * inner.clamp(0.0, 1.0) * half.cos();
    let at = |i: u32| {
        let reach = if i % 2 == 0 { far } else { near };
        let turn = f64::from(i) * half - FRAC_PI_2;
        center + Vec2::new(turn.cos(), turn.sin()) * reach
    };
    let count = 2 * n;
    // Which way out is from the side from point `i` to the next.
    let out = |i: u32| {
        let way = at((i + 1) % count) - at(i % count);
        let long = way.hypot().max(1e-12);
        Vec2::new(way.y, -way.x) / long
    };
    let mut path = BezPath::new();
    let mut started = false;
    let to = |path: &mut BezPath, p: Point, started: &mut bool| {
        if *started {
            path.line_to(p);
        } else {
            path.move_to(p);
            *started = true;
        }
    };
    for i in 0..count {
        let (before, after) = (out((i + count - 1) % count), out(i));
        let bend = before.cross(after);
        if i % 2 == 0 {
            // A point: an arc from the side before it to the one after.
            to(&mut path, at(i) + before * corner, &mut started);
            if corner > 0.0 {
                let turn = bend.atan2(before.dot(after));
                let arc = Arc::new(at(i), Vec2::new(corner, corner), before.atan2(), turn, 0.0);
                path.extend(arc.path_elements(corner * 1e-4).skip(1));
            }
        } else if bend.abs() > 1e-6 {
            // A notch: where the two sides meet, or the round that touches both.
            let middle = before + after;
            let half_cos = middle.hypot2() / 4.0;
            let meet = at(i) + middle * (corner / (2.0 * half_cos).max(1e-9));
            if notch > 0.0 {
                let (p, q) = (
                    at((i + count - 1) % count) + before * corner,
                    at((i + 1) % count) + after * corner,
                );
                if let Some((a, d, b, c)) = round_corner(p, meet, q, notch) {
                    to(&mut path, a, &mut started);
                    path.curve_to(b, c, d);
                    continue;
                }
            }
            to(&mut path, meet, &mut started);
        }
    }
    path.close_path();
    path
}

fn lobes(center: Point, radius: f64, n: u32, depth: f64) -> BezPath {
    let steps = n.max(1) * 8;
    let n = f64::from(n);
    let at = |i: i64| {
        #[allow(clippy::cast_precision_loss, reason = "a few hundred at most")]
        let t = i as f64 / f64::from(steps) * TAU;
        let far = radius * (1.0 + depth * (n * t).cos());
        center + Vec2::new((t - FRAC_PI_2).cos(), (t - FRAC_PI_2).sin()) * far
    };
    let mut path = BezPath::new();
    path.move_to(at(0));
    for i in 0..i64::from(steps) {
        let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        path.curve_to(b + (c - a) / 6.0, c - (d - b) / 6.0, c);
    }
    path.close_path();
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Region;

    fn area(path: &BezPath) -> f64 {
        Region::of(path, Winding::EvenOdd, 0.005).area()
    }

    #[test]
    fn a_path_is_read_as_it_is_drawn() {
        let path = BezPath::from_svg("M0 0C5 0 10 5 10 10L10 20L0 20Z").unwrap();
        let subs = Sub::all_of(&path);
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].knots.len(), 4);
        assert!(subs[0].closed);
        let shape = Shape::Path {
            subs,
            winding: Winding::NonZero,
        };
        assert!((area(&shape.path()) - area(&path)).abs() < 1e-6);
    }

    #[test]
    fn a_round_knot_takes_no_more_than_half_of_a_side() {
        let knots = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)].map(|(x, y)| Knot {
            round: 100.0,
            ..Knot::corner(Point::new(x, y))
        });
        let mut path = BezPath::new();
        Sub {
            knots: knots.to_vec(),
            closed: true,
        }
        .draw(&mut path);
        // A circle, as nearly as four curves make one.
        assert!((area(&path) - PI * 25.0).abs() < 0.1, "{}", area(&path));
    }

    #[test]
    fn a_polygon_reaches_its_radius_however_round_it_is() {
        for corner in [0.0, 3.0, 10.0] {
            let path = ngon(Point::new(50.0, 50.0), 40.0, 6, corner, 1.0, 0.0);
            let top = path.bounding_box().y0;
            assert!((top - 10.0).abs() < 0.01, "{corner}: {top}");
        }
        let hexagon = ngon(Point::ZERO, 10.0, 6, 0.0, 1.0, 0.0);
        assert!((area(&hexagon) - 259.8).abs() < 0.1);
        let star = ngon(Point::ZERO, 10.0, 5, 0.0, 0.42, 0.0);
        assert!(area(&star) < 100.0);
    }

    #[test]
    fn a_star_with_round_notches_is_larger_and_has_no_kink() {
        let sharp = ngon(Point::ZERO, 20.0, 5, 2.0, 0.5, 0.0);
        let round = ngon(Point::ZERO, 20.0, 5, 2.0, 0.5, 3.0);
        assert!(area(&round) > area(&sharp));
        assert!(round.bounding_box().width() - sharp.bounding_box().width() < 0.01);
    }

    #[test]
    fn a_shape_put_in_another_box_fills_it() {
        let from = Rect::new(0.0, 0.0, 10.0, 20.0);
        let to = Rect::new(5.0, 5.0, 25.0, 15.0);
        let shapes = [
            Shape::Rect {
                rect: from,
                radii: [1.0; 4],
                smooth: 0.0,
            },
            Shape::Ellipse {
                center: from.center(),
                radii: Vec2::new(5.0, 10.0),
                start: 0.0,
                sweep: 360.0,
                hole: 0.0,
            },
            Shape::Path {
                subs: Sub::all_of(&from.to_path(0.1)),
                winding: Winding::NonZero,
            },
        ];
        for mut shape in shapes {
            shape.fit_to(from, to);
            let found = shape.path().bounding_box();
            assert!((found.x0 - to.x0).abs() < 0.01 && (found.y1 - to.y1).abs() < 0.01);
        }
    }

    #[test]
    fn part_of_a_ring_has_an_inside_and_an_arc_has_two_ends() {
        let ring = ellipse(Point::ZERO, Vec2::new(10.0, 10.0), 0.0, 180.0, 0.5);
        assert!(
            (area(&ring) - PI * 75.0 / 2.0).abs() < 0.2,
            "{}",
            area(&ring)
        );
        let arc = Shape::Ellipse {
            center: Point::ZERO,
            radii: Vec2::new(1.0, 1.0),
            start: 0.0,
            sweep: 90.0,
            hole: 0.0,
        };
        assert!(arc.is_open());
    }
}
