//! The geometry everything else is made of: a path of curves, the region it
//! covers, and the way from one to the other.
//!
//! A drawing is kept as curves ([`BezPath`]). What curves do badly (uniting,
//! taking away, growing by a distance) is done on a [`Region`], which is
//! polygons fine enough that no eye tells, and [`Region::path`] fits few curves
//! to the result again.

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::simplify::SimplifyShape;
use i_overlay::float::single::SingleFloatOverlay;
use i_overlay::mesh::float::stroke::offset::StrokeOffset;
use i_overlay::mesh::float::style::{LineCap, LineJoin, StrokeStyle};
use kurbo::{BezPath, CubicBez, ParamCurve, PathEl, PathSeg, Point, Rect, Shape, Vec2};

/// How far a polygon may be from the curve it stands for, in the units of a
/// drawing of `size` across.
#[must_use]
pub fn tolerance(size: f64) -> f64 {
    (size / 6000.0).clamp(0.002, 0.2)
}

/// Points one after the other, and whether the last goes back to the first.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Line {
    /// The points, none of them twice in a row.
    pub points: Vec<Point>,
    /// Whether it closes.
    pub closed: bool,
}

/// The subpaths of `path` as straight pieces no further than `tolerance` from it.
#[must_use]
pub fn flatten(path: &BezPath, tolerance: f64) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut now = Line::default();
    let push = |now: &mut Line, p: Point| {
        if now
            .points
            .last()
            .is_none_or(|q| q.distance_squared(p) > 1e-16)
        {
            now.points.push(p);
        }
    };
    let end = |now: &mut Line, lines: &mut Vec<Line>, closed: bool| {
        let mut line = std::mem::take(now);
        if closed && line.points.len() > 1 {
            let same = line.points.first().zip(line.points.last());
            if same.is_some_and(|(a, b)| a.distance_squared(*b) < 1e-14) {
                line.points.pop();
            }
        }
        line.closed = closed;
        if !line.points.is_empty() {
            lines.push(line);
        }
    };
    kurbo::flatten(path, tolerance, |el| match el {
        PathEl::MoveTo(p) => {
            end(&mut now, &mut lines, false);
            push(&mut now, p);
        }
        PathEl::LineTo(p) => push(&mut now, p),
        PathEl::ClosePath => {
            let start = now.points.first().copied();
            end(&mut now, &mut lines, true);
            // What comes after a close with no move starts where it did.
            now.points.extend(start);
        }
        PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
    });
    if now.points.len() > 1 || lines.is_empty() {
        end(&mut now, &mut lines, false);
    }
    lines
}

/// How the parts of a path that overlap are filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Winding {
    /// All of it.
    #[default]
    NonZero,
    /// Every other part.
    EvenOdd,
}

impl Winding {
    const fn rule(self) -> FillRule {
        match self {
            Self::NonZero => FillRule::NonZero,
            Self::EvenOdd => FillRule::EvenOdd,
        }
    }
}

/// How a line ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Cap {
    /// Where it ends.
    Butt,
    /// In half a circle.
    #[default]
    Round,
    /// In half a square.
    Square,
}

/// How a line turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Join {
    /// To a point.
    Miter,
    /// In an arc.
    #[default]
    Round,
    /// Cut off.
    Bevel,
}

/// What a set of outlines covers: shapes, each its outline and then its holes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Region {
    shapes: Vec<Vec<Vec<[f64; 2]>>>,
    /// How far its points may be from what they stand for.
    tolerance: f64,
}

/// The angle between the points of an arc of `radius` drawn to `tolerance`.
fn arc_step(radius: f64, tolerance: f64) -> f64 {
    (2.0 * (1.0 - tolerance / radius.max(tolerance * 1.01)).acos()).clamp(0.05, 0.6)
}

impl Region {
    /// Nothing, with what is added to it drawn to `tolerance`.
    #[must_use]
    pub const fn empty(tolerance: f64) -> Self {
        Self {
            shapes: Vec::new(),
            tolerance,
        }
    }

    /// What `path` covers when it is filled.
    #[must_use]
    pub fn of(path: &BezPath, winding: Winding, tolerance: f64) -> Self {
        let rings: Vec<Vec<[f64; 2]>> = flatten(path, tolerance)
            .into_iter()
            .filter(|line| line.points.len() > 2)
            .map(|line| line.points.iter().map(|p| [p.x, p.y]).collect())
            .collect();
        if rings.is_empty() {
            return Self::empty(tolerance);
        }
        Self {
            shapes: rings.simplify_shape(winding.rule()),
            tolerance,
        }
    }

    /// What a pen `width` wide covers along `path`.
    #[must_use]
    pub fn stroked(path: &BezPath, width: f64, cap: Cap, join: Join, tolerance: f64) -> Self {
        let mut all = Self::empty(tolerance);
        if width <= 0.0 {
            return all;
        }
        let step = arc_step(width / 2.0, tolerance);
        let end = || match cap {
            Cap::Butt => LineCap::Butt,
            Cap::Round => LineCap::Round(step),
            Cap::Square => LineCap::Square,
        };
        let style = || {
            StrokeStyle::new(width)
                .start_cap(end())
                .end_cap(end())
                .line_join(match join {
                    Join::Miter => LineJoin::Miter(0.5),
                    Join::Round => LineJoin::Round(step),
                    Join::Bevel => LineJoin::Bevel,
                })
        };
        for line in flatten(path, tolerance) {
            let points: Vec<[f64; 2]> = line.points.iter().map(|p| [p.x, p.y]).collect();
            if let [[x, y]] = points[..] {
                // A line with no length is its two ends.
                if cap != Cap::Butt {
                    let half = width / 2.0;
                    let dot = match cap {
                        Cap::Round => kurbo::Circle::new((x, y), half).to_path(tolerance),
                        _ => Rect::new(x - half, y - half, x + half, y + half).to_path(tolerance),
                    };
                    all = all.with(&Self::of(&dot, Winding::NonZero, tolerance));
                }
                continue;
            }
            let shapes = vec![points].stroke(style(), line.closed);
            all = all.with(&Self { shapes, tolerance });
        }
        all
    }

    /// Whether it covers nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    /// Its outlines and holes: for each shape, the outline first.
    #[must_use]
    pub fn shapes(&self) -> &[Vec<Vec<[f64; 2]>>] {
        &self.shapes
    }

    fn overlay(&self, other: &Self, rule: OverlayRule) -> Self {
        Self {
            shapes: self.shapes.overlay(&other.shapes, rule, FillRule::NonZero),
            tolerance: self.tolerance,
        }
    }

    /// This and `other`, without consuming `self`.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        if other.is_empty() {
            return self.copy();
        }
        if self.is_empty() {
            return other.copy();
        }
        self.overlay(other, OverlayRule::Union)
    }

    /// This but for what `other` covers, without consuming `self`.
    #[must_use]
    pub fn difference(&self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return self.copy();
        }
        self.overlay(other, OverlayRule::Difference)
    }

    /// What both cover, without consuming `self`.
    #[must_use]
    pub fn intersection(&self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::empty(self.tolerance);
        }
        self.overlay(other, OverlayRule::Intersect)
    }

    /// Its edge moved out by `by`, or in when it is under zero, without consuming
    /// `self`.
    #[must_use]
    pub fn offset(&self, by: f64) -> Self {
        if self.is_empty() || by.abs() < 1e-9 {
            return self.copy();
        }
        let rim = self.rim(by.abs());
        if by > 0.0 {
            self.union(&rim)
        } else {
            self.difference(&rim)
        }
    }

    /// A copy of this region's outlines and holes.
    #[must_use]
    pub fn copy(&self) -> Self {
        Self {
            shapes: self
                .shapes
                .iter()
                .map(|shape| {
                    shape
                        .iter()
                        .map(|ring| Vec::from(ring.as_slice()))
                        .collect()
                })
                .collect(),
            tolerance: self.tolerance,
        }
    }

    /// This and `other`.
    #[must_use]
    pub fn with(self, other: &Self) -> Self {
        if other.is_empty() {
            return self;
        }
        if self.is_empty() {
            return Self {
                shapes: other.shapes.iter().map(Vec::clone).collect(),
                tolerance: self.tolerance,
            };
        }
        self.overlay(other, OverlayRule::Union)
    }

    /// This but for what `other` covers.
    #[must_use]
    pub fn without(self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return self;
        }
        self.overlay(other, OverlayRule::Difference)
    }

    /// What both cover.
    #[must_use]
    pub fn within(self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::empty(self.tolerance);
        }
        self.overlay(other, OverlayRule::Intersect)
    }

    /// What only one of the two covers.
    #[must_use]
    pub fn either(self, other: &Self) -> Self {
        if other.is_empty() {
            return self;
        }
        if self.is_empty() {
            return self.with(other);
        }
        self.overlay(other, OverlayRule::Xor)
    }

    /// The strip `by` wide on each side of its edge.
    fn rim(&self, by: f64) -> Self {
        let step = arc_step(by, self.tolerance);
        let rings: Vec<Vec<[f64; 2]>> = self.shapes.iter().flatten().map(Vec::clone).collect();
        Self {
            shapes: rings.stroke(
                StrokeStyle::new(2.0 * by)
                    .start_cap(LineCap::Round(step))
                    .end_cap(LineCap::Round(step))
                    .line_join(LineJoin::Round(step)),
                true,
            ),
            tolerance: self.tolerance,
        }
    }

    /// Its edge moved out by `by`, or in when it is under zero.
    #[must_use]
    pub fn grown(self, by: f64) -> Self {
        if self.is_empty() || by.abs() < 1e-9 {
            return self;
        }
        let rim = self.rim(by.abs());
        if by > 0.0 {
            self.with(&rim)
        } else {
            self.without(&rim)
        }
    }

    /// Its inner corners and narrow gaps filled as far as a round of `radius`
    /// would not reach into them: what RFC-0091 calls to melt.
    #[must_use]
    pub fn melted(self, radius: f64) -> Self {
        if radius <= 0.0 {
            return self;
        }
        self.grown(radius).grown(-radius)
    }

    /// How much it covers.
    #[must_use]
    pub fn area(&self) -> f64 {
        self.shapes
            .iter()
            .flatten()
            .map(|r| signed_area(r))
            .sum::<f64>()
            .abs()
    }

    /// How many parts and how many holes over `least` it has.
    #[must_use]
    pub fn parts(&self, least: f64) -> (usize, usize) {
        let large = |ring: &&Vec<[f64; 2]>| signed_area(ring).abs() > least;
        self.shapes.iter().fold((0, 0), |(parts, holes), shape| {
            let mut rings = shape.iter();
            let outer = rings.next().filter(large);
            (
                parts + usize::from(outer.is_some()),
                holes + rings.filter(large).count(),
            )
        })
    }

    /// The box it is in, or `None` when it covers nothing.
    #[must_use]
    pub fn bounds(&self) -> Option<Rect> {
        let mut points = self.shapes.iter().flatten().flatten();
        let first = points.next()?;
        let start = Rect::new(first[0], first[1], first[0], first[1]);
        Some(points.fold(start, |b, p| b.union_pt((p[0], p[1]))))
    }

    /// Its outlines as few curves, close enough that no eye tells.
    #[must_use]
    pub fn path(&self) -> BezPath {
        let size = self.bounds().map_or(1.0, |b| b.width().max(b.height()));
        let tolerance = (self.tolerance * 3.0).max(size / 4000.0);
        let mut path = BezPath::new();
        for ring in self.shapes.iter().flatten() {
            let points: Vec<Point> = ring.iter().map(|p| Point::new(p[0], p[1])).collect();
            fit_closed(&plain(&points, tolerance * 0.15), tolerance, &mut path);
        }
        path
    }

    /// Its outlines as the straight pieces they are.
    #[must_use]
    pub fn polygons(&self) -> BezPath {
        let mut path = BezPath::new();
        for ring in self.shapes.iter().flatten() {
            let mut points = ring.iter();
            if let Some(p) = points.next() {
                path.move_to((p[0], p[1]));
                points.for_each(|p| path.line_to((p[0], p[1])));
                path.close_path();
            }
        }
        path
    }
}

/// The area inside of a closed ring, over zero when it turns one way and under it
/// when it turns the other.
fn signed_area(ring: &[[f64; 2]]) -> f64 {
    let next = ring.iter().cycle().skip(1);
    ring.iter()
        .zip(next)
        .map(|(a, b)| a[0].mul_add(b[1], -(a[1] * b[0])))
        .sum::<f64>()
        / 2.0
}

fn unit(v: Vec2) -> Vec2 {
    let long = v.hypot();
    if long > 0.0 { v / long } else { v }
}

/// The closed ring `points` without those that are within `off` of the sides that are
/// left. What was grown and shrunk has a few at every corner of what it was made from,
/// and they say nothing of its form.
fn plain(points: &[Point], off: f64) -> Vec<Point> {
    let Some(&start) = points.first() else {
        return Vec::new();
    };
    let far = |among: std::ops::Range<usize>, of: &dyn Fn(Point) -> f64| {
        among.fold((0, 0.0), |(at, most), i| {
            let d = of(points[i % points.len()]);
            if d > most { (i, d) } else { (at, most) }
        })
    };
    let n = points.len();
    let (across, _) = far(0..n, &|p| p.distance(start));
    if across == 0 {
        return vec![start];
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[across] = true;
    let mut open = vec![(0, across), (across, n)];
    while let Some((a, b)) = open.pop() {
        let side = PathSeg::Line(kurbo::Line::new(points[a], points[b % n]));
        let (worst, much) = far(a + 1..b, &|p| nearest(&side, p).1);
        if much > off {
            keep[worst] = true;
            open.extend([(a, worst), (worst, b)]);
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, kept)| kept.then_some(*p))
        .collect()
}

/// The way a curve goes at `b`, when it goes by `a`, `b` and `c`. A side goes as the
/// curve does in its middle, so the shorter of the two says more of it.
fn through(a: Point, b: Point, c: Point) -> Vec2 {
    let (before, after) = (b - a, c - b);
    unit(unit(before) * after.hypot() + unit(after) * before.hypot())
}

/// The way a curve leaves `a`, when it goes on by `b` and `c`: the first side turned back
/// by as much as the curve turned since it left.
fn leaving(a: &Point, b: &Point, c: Option<&Point>) -> Vec2 {
    let first = *b - *a;
    let own = unit(first);
    let Some(next) = c.map(|c| *c - *b).filter(|n| own.dot(unit(*n)) > 0.9) else {
        return own;
    };
    let share = first.hypot() / (first.hypot() + next.hypot()).max(1e-12);
    unit(own - (unit(next) - own) * share)
}

/// Fits few curves to the closed ring `points` and adds them to `path`. A long side
/// stays a line and a sharp turn a corner.
pub fn fit_closed(points: &[Point], tolerance: f64, path: &mut BezPath) {
    let n = points.len();
    if n < 3 {
        return;
    }
    let at = |i: usize| points[i % n];
    let side = |i: usize| at(i + 1) - at(i);
    // How long the sides near it are says what a long one is: an arc is drawn with
    // sides of one length, and a straight edge is one side. Two are looked at each way,
    // since the edge of a pen along a curve goes long and short by turns.
    let around: f64 = (0..n).map(|i| side(i).hypot()).sum();
    let long = |i: usize| {
        let own = side(i).hypot();
        let near = |a: usize, b: usize| side(i + a).hypot().max(side(i + b).hypot());
        let (before, after) = (near(n - 1, n - 2), near(1, 2));
        own > tolerance * 12.0 && own > 2.6 * before.min(after) && own > around / 400.0
            || own > around / 9.0
    };
    let corner = |i: usize| {
        let before = i + n - 1;
        long(before) || long(i) || unit(side(before)).dot(unit(side(i))) < 0.9
    };
    let Some(first) = (0..n).find(|&i| corner(i)) else {
        // Round all along: start anywhere, and leave it as it is entered.
        let mut ring: Vec<Point> = points.to_vec();
        ring.push(points[0]);
        let way = through(at(n - 1), at(0), at(1));
        path.move_to(points[0]);
        // In halves, so a circle is not one curve on itself.
        let half = n / 2;
        let across = through(at(half - 1), at(half), at(half + 1));
        fit(&ring[..=half], way, across, tolerance, path);
        fit(&ring[half..], across, way, tolerance, path);
        path.close_path();
        return;
    };
    path.move_to(at(first));
    let mut i = 0;
    while i < n {
        let from = first + i;
        if long(from) {
            i += 1;
            // The last one is what closing draws.
            if i < n {
                path.line_to(at(from + 1));
            }
            continue;
        }
        let mut run = vec![at(from), at(from + 1)];
        let mut taken = 1;
        while i + taken < n && !corner(from + taken) {
            run.push(at(from + taken + 1));
            taken += 1;
        }
        fit_run(&run, tolerance, path);
        i += taken;
    }
    path.close_path();
}

/// Fits few curves to `run`, which has no corners, from where `path` is.
fn fit_run(run: &[Point], tolerance: f64, path: &mut BezPath) {
    let [first, second, ..] = run else { return };
    let start = leaving(first, second, run.get(2));
    let mut back = run.iter().rev();
    let end = match (back.next(), back.next()) {
        (Some(last), Some(before)) => -leaving(last, before, back.next()),
        _ => start,
    };
    fit(run, start, end, tolerance, path);
}

/// Fits few curves to `points`, which are on a line and not from a hand: where they
/// turn sharply there is a corner.
#[must_use]
pub fn fit_line(points: &[Point], tolerance: f64) -> BezPath {
    let mut path = BezPath::new();
    let Some(&first) = points.first() else {
        return path;
    };
    path.move_to(first);
    let mut from = 0;
    for i in 1..points.len() {
        let turns = points
            .get(i + 1)
            .is_none_or(|next| unit(points[i] - points[i - 1]).dot(unit(*next - points[i])) < 0.9);
        if turns {
            fit_run(&points[from..=i], tolerance, &mut path);
            from = i;
        }
    }
    path
}

/// Fits few curves to the open run of `points`, as a hand drew it.
#[must_use]
pub fn fit_open(points: &[Point], tolerance: f64) -> BezPath {
    let mut path = BezPath::new();
    let mut clean: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if clean.last().is_none_or(|q| q.distance(p) > tolerance * 0.2) {
            clean.push(p);
        }
    }
    let Some(&first) = clean.first() else {
        return path;
    };
    path.move_to(first);
    if clean.len() == 1 {
        path.line_to(first);
        return path;
    }
    // A turn sharper than a hand's curve is a corner, and splits the run. It is
    // looked for over a stretch, since two points say little of a hand.
    let mut splits = vec![0];
    for i in 1..clean.len() - 1 {
        let reach = |step: isize| {
            let mut j = i;
            while clean[j].distance(clean[i]) < tolerance * 5.0 {
                let Some(next) = j.checked_add_signed(step).filter(|j| *j < clean.len()) else {
                    break;
                };
                j = next;
            }
            clean[j]
        };
        let (before, after) = (reach(-1), reach(1));
        let turn = unit(clean[i] - before).dot(unit(after - clean[i]));
        let last = splits.last().copied().unwrap_or(0);
        if turn < 0.2 && clean[i].distance(clean[last]) > tolerance * 6.0 {
            splits.push(i);
        }
    }
    splits.push(clean.len() - 1);
    for pair in splits.windows(2) {
        let run = &clean[pair[0]..=pair[1]];
        if run.len() < 2 {
            continue;
        }
        let ends = |a: usize, b: usize| unit(run[b] - run[a]);
        let last = run.len() - 1;
        let look = (last / 4).clamp(1, 3);
        fit(
            run,
            ends(0, look),
            ends(last - look, last),
            tolerance,
            &mut path,
        );
    }
    path
}

/// Schneider's fit of cubics to the points `p`, leaving along `from` and arriving
/// along `to`, which are of length one.
fn fit(p: &[Point], from: Vec2, to: Vec2, tolerance: f64, path: &mut BezPath) {
    let n = p.len();
    let (Some(&a), Some(&d)) = (p.first(), p.last()) else {
        return;
    };
    // Two points are a side of the polygon and nothing says it bends, and more
    // that are all beside the line between their ends are that line.
    let chord = PathSeg::Line(kurbo::Line::new(a, d));
    let straight = |q: &Point| nearest(&chord, *q).1 < tolerance * 0.35;
    let faces = |way: Vec2| way.dot(unit(d - a)) > 0.97;
    if n < 3 || (faces(from) && faces(to) && p.iter().all(straight)) {
        path.line_to(d);
        return;
    }
    let mut u = vec![0.0; n];
    for i in 1..n {
        u[i] = u[i - 1] + p[i].distance(p[i - 1]);
    }
    let whole = u[n - 1];
    for x in &mut u {
        *x /= whole;
    }
    let mut split = n / 2;
    for _ in 0..6 {
        let curve = nearest_cubic(p, &u, from, to);
        let mut worst = 0.0;
        for (i, (&t, &q)) in u.iter().zip(p).enumerate() {
            let off = curve.eval(t).distance(q);
            if off > worst {
                worst = off;
                split = i;
            }
        }
        if worst < tolerance {
            path.curve_to(curve.p1, curve.p2, curve.p3);
            return;
        }
        if worst > tolerance * 30.0 {
            break;
        }
        for (t, &q) in u.iter_mut().zip(p) {
            *t = closer(&curve, *t, q);
        }
    }
    let split = split.clamp(1, n - 2);
    let way = through(p[split - 1], p[split], p[split + 1]);
    fit(&p[..=split], from, way, tolerance, path);
    fit(&p[split..], way, to, tolerance, path);
}

/// The cubic from the first of `p` to the last, along `from` and `to`, that is
/// nearest to them at the places `u`.
fn nearest_cubic(p: &[Point], u: &[f64], from: Vec2, to: Vec2) -> CubicBez {
    let (a, d) = (p[0], p[p.len() - 1]);
    let (mut c00, mut c01, mut c11, mut x0, mut x1) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (&t, &q) in u.iter().zip(p) {
        let v = 1.0 - t;
        let (b0, b1, b2, b3) = (v * v * v, 3.0 * t * v * v, 3.0 * t * t * v, t * t * t);
        let (left, right) = (from * b1, to * -b2);
        let rest = q.to_vec2() - a.to_vec2() * (b0 + b1) - d.to_vec2() * (b2 + b3);
        c00 += left.dot(left);
        c01 += left.dot(right);
        c11 += right.dot(right);
        x0 += left.dot(rest);
        x1 += right.dot(rest);
    }
    let far = a.distance(d);
    let det = c00 * c11 - c01 * c01;
    let (mut l, mut r) = if det.abs() < 1e-18 {
        (0.0, 0.0)
    } else {
        ((x0 * c11 - x1 * c01) / det, (c00 * x1 - c01 * x0) / det)
    };
    // A handle longer than the way there is one that found the points and nothing in
    // between, as few points nearly in a line allow.
    let long: f64 = p.windows(2).map(|p| p[0].distance(p[1])).sum();
    let odd = |handle: f64| !(1e-3 * far..=long).contains(&handle);
    if odd(l) || odd(r) {
        l = far / 3.0;
        r = far / 3.0;
    }
    CubicBez::new(a, a + from * l, d - to * r, d)
}

/// The place on `curve` a step of Newton's nearer to `q` than `t` is.
fn closer(curve: &CubicBez, t: f64, q: Point) -> f64 {
    let v = 1.0 - t;
    let off = curve.eval(t) - q;
    let first = (curve.p1 - curve.p0) * (3.0 * v * v)
        + (curve.p2 - curve.p1) * (6.0 * v * t)
        + (curve.p3 - curve.p2) * (3.0 * t * t);
    let second = ((curve.p2 - curve.p1) - (curve.p1 - curve.p0)) * (6.0 * v)
        + ((curve.p3 - curve.p2) - (curve.p2 - curve.p1)) * (6.0 * t);
    let slope = first.dot(first) + off.dot(second);
    if slope.abs() < 1e-18 {
        t
    } else {
        (t - off.dot(first) / slope).clamp(0.0, 1.0)
    }
}

/// The box round what `path` draws, or `None` for a path that draws nothing.
#[must_use]
pub fn bounds(path: &BezPath) -> Option<Rect> {
    let started = path
        .elements()
        .iter()
        .any(|e| !matches!(e, PathEl::ClosePath));
    started.then(|| {
        let b = path.bounding_box();
        // A path of moves alone has a box of nothing at the origin.
        if path.segments().next().is_none() {
            path.elements()
                .iter()
                .find_map(PathEl::end_point)
                .map_or(b, |p| Rect::from_points(p, p))
        } else {
            b
        }
    })
}

/// The union of two boxes when either may be missing.
#[must_use]
pub fn joined(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}

/// Whether `at` is inside of `path` filled by `winding`.
#[must_use]
pub fn contains(path: &BezPath, winding: Winding, at: Point) -> bool {
    let turns = path.winding(at);
    match winding {
        Winding::NonZero => turns != 0,
        Winding::EvenOdd => turns % 2 != 0,
    }
}

/// How far `at` is from the line of `path`.
#[must_use]
pub fn distance(path: &BezPath, at: Point) -> f64 {
    path.segments()
        .map(|s| nearest(&s, at).1)
        .fold(f64::INFINITY, f64::min)
}

/// The place on `segment` nearest to `at`, and how far that is.
///
/// `kurbo` has its own, which goes by the curve's quadratics and misses on a curve
/// that is straight. A hand draws many of those.
#[must_use]
pub fn nearest(segment: &PathSeg, at: Point) -> (f64, f64) {
    const LOOKS: u32 = 16;
    if let PathSeg::Line(line) = segment {
        let way = line.p1 - line.p0;
        let long = way.hypot2();
        let t = if long > 0.0 {
            ((at - line.p0).dot(way) / long).clamp(0.0, 1.0)
        } else {
            0.0
        };
        return (t, line.eval(t).distance(at));
    }
    let far = |t: f64| segment.eval(t).distance_squared(at);
    let step = 1.0 / f64::from(LOOKS);
    let mut best = (0..=LOOKS)
        .map(|i| f64::from(i) * step)
        .map(|t| (t, far(t)))
        .fold((0.0, f64::INFINITY), |b, c| if c.1 < b.1 { c } else { b });
    // Halving round the best look finds it as well as a pixel asks.
    let mut reach = step;
    while reach > 1e-6 {
        reach *= 0.5;
        for t in [best.0 - reach, best.0 + reach] {
            let t = t.clamp(0.0, 1.0);
            let d = far(t);
            if d < best.1 {
                best = (t, d);
            }
        }
    }
    (best.0, best.1.sqrt())
}

/// The points at every `step` along `path`, each with the way it goes there.
#[must_use]
pub fn walk(path: &BezPath, step: f64) -> Vec<(Point, Vec2)> {
    use kurbo::ParamCurveArclen;
    let mut out = Vec::new();
    let mut left = 0.0;
    for segment in path.segments() {
        let long = segment.arclen(1e-3);
        while left <= long {
            let t = if long > 0.0 {
                segment.inv_arclen(left, 1e-3)
            } else {
                0.0
            };
            out.push((segment.eval(t), way(&segment, t)));
            left += step.max(1e-3);
        }
        left -= long;
    }
    out
}

/// The way `segment` goes at `t`, of length one.
#[must_use]
pub fn way(segment: &PathSeg, t: f64) -> Vec2 {
    let near = |t: f64| segment.eval(t.clamp(0.0, 1.0));
    unit(near(t + 1e-3) - near(t - 1e-3))
}

/// How long the line of `path` is.
#[must_use]
pub fn length(path: &BezPath) -> f64 {
    use kurbo::ParamCurveArclen;
    path.segments().map(|s| s.arclen(1e-3)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Circle;

    fn circle(r: f64) -> BezPath {
        Circle::new((50.0, 50.0), r).to_path(1e-3)
    }

    #[test]
    fn a_region_grows_and_comes_back() {
        let region = Region::of(&circle(20.0), Winding::NonZero, 0.01);
        let area = std::f64::consts::PI * 400.0;
        assert!((region.area() - area).abs() < 2.0, "{}", region.area());
        let grown = region.grown(5.0);
        assert!((grown.area() - std::f64::consts::PI * 625.0).abs() < 3.0);
        assert!((grown.grown(-5.0).area() - area).abs() < 3.0);
    }

    #[test]
    fn two_that_touch_are_one_and_what_is_taken_is_gone() {
        let a = Region::of(
            &Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.1),
            Winding::NonZero,
            0.01,
        );
        let b = Region::of(
            &Rect::new(5.0, 0.0, 15.0, 10.0).to_path(0.1),
            Winding::NonZero,
            0.01,
        );
        let area = |r: Region| r.area().round();
        assert!((area(a.union(&b)) - 150.0).abs() < 0.1);
        assert!((area(a.difference(&b)) - 50.0).abs() < 0.1);
        assert!((area(a.intersection(&b)) - 50.0).abs() < 0.1);
        assert!((area(a.either(&b)) - 100.0).abs() < 0.1);
    }

    #[test]
    fn melting_fills_the_corner_between_two_lines_and_nothing_else() {
        let mut cross = BezPath::new();
        cross.move_to((0.0, 10.0));
        cross.line_to((20.0, 10.0));
        cross.move_to((10.0, 0.0));
        cross.line_to((10.0, 20.0));
        let line = Region::stroked(&cross, 2.0, Cap::Round, Join::Round, 0.005);
        let before = line.area();
        let melted = line.melted(1.0);
        // Four corners, each a square of 1 less a quarter of a circle.
        let filled = 4.0 * (1.0 - std::f64::consts::PI / 4.0);
        assert!(
            (melted.area() - before - filled).abs() < 0.03,
            "{}",
            melted.area() - before
        );
    }

    #[test]
    fn a_circle_is_few_curves_again() {
        let path = Region::of(&circle(20.0), Winding::NonZero, 0.01).path();
        assert!(path.segments().count() <= 10, "{}", path.segments().count());
        assert!((path.area().abs() - std::f64::consts::PI * 400.0).abs() < 2.0);
    }

    #[test]
    fn a_square_keeps_its_four_corners() {
        let square = Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.1);
        let path = Region::of(&square, Winding::NonZero, 0.01).path();
        assert_eq!(path.segments().count(), 4);
        assert!(path.segments().all(|s| matches!(s, PathSeg::Line(_))));
    }

    #[test]
    fn what_a_hand_draws_is_a_few_curves_with_its_corners() {
        let mut points: Vec<Point> = (0..60)
            .map(|i| f64::from(i) / 59.0 * std::f64::consts::PI)
            .map(|a| Point::new(50.0 - 40.0 * a.cos(), 50.0 - 40.0 * a.sin()))
            .collect();
        // Then straight back, which is a corner.
        points.extend((1..30).map(|i| Point::new(90.0 - 80.0 * f64::from(i) / 29.0, 50.0)));
        let path = fit_open(&points, 0.8);
        let n = path.segments().count();
        assert!((2..=6).contains(&n), "{n}: {}", path.to_svg());
        let off = points
            .iter()
            .map(|&p| distance(&path, p))
            .fold(0.0, f64::max);
        assert!(off < 1.7, "{off}");
        assert!(
            distance(&path, Point::new(90.0, 50.0)) < 0.5,
            "the corner stays"
        );
    }

    #[test]
    fn a_dot_is_a_line_with_no_length() {
        let mut dot = BezPath::new();
        dot.move_to((5.0, 5.0));
        dot.line_to((5.0, 5.0));
        let round = Region::stroked(&dot, 4.0, Cap::Round, Join::Round, 0.005);
        assert!((round.area() - std::f64::consts::PI * 4.0).abs() < 0.1);
        assert!(Region::stroked(&dot, 4.0, Cap::Butt, Join::Round, 0.005).is_empty());
    }

    #[test]
    fn walking_a_path_takes_even_steps() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((10.0, 0.0));
        path.line_to((10.0, 10.0));
        let steps = walk(&path, 4.0);
        assert_eq!(steps.len(), 6);
        assert!(steps[3].0.distance(Point::new(10.0, 2.0)) < 0.01);
        assert!((steps[3].1 - Vec2::new(0.0, 1.0)).hypot() < 0.01);
    }

    #[test]
    fn no_curve_of_a_fit_goes_out_of_what_it_fits() {
        // A few points nearly in a line, which a cubic can go by from far away.
        let points: Vec<Point> = [
            (0.0, 0.0),
            (1.0, 0.47),
            (2.0, 0.99),
            (2.3, 1.13),
            (4.0, 2.1),
        ]
        .into_iter()
        .map(Point::from)
        .collect();
        for tolerance in [0.001, 0.005, 0.02, 0.1] {
            let mut path = BezPath::new();
            path.move_to(points[0]);
            let ways = (Vec2::new(0.9, 0.43), Vec2::new(0.86, 0.5));
            fit(&points, unit(ways.0), unit(ways.1), tolerance, &mut path);
            let all = path.control_box();
            assert!(all.x0 > -0.5 && all.x1 < 4.5, "{tolerance}: {all:?}");
        }
    }

    #[test]
    fn a_line_that_was_melted_is_still_few_curves() {
        let ring = kurbo::Circle::new((12.0, 12.0), 8.25).to_path(1e-4);
        let rect = kurbo::RoundedRect::new(4.0, 4.0, 20.0, 20.0, 3.0).to_path(1e-4);
        for (path, most) in [(ring, 24), (rect, 24)] {
            let line = Region::stroked(&path, 1.75, Cap::Round, Join::Round, 0.002).melted(0.7);
            let (whole, fitted) = (line.area(), line.path());
            let curves = fitted.elements().len();
            assert!(curves <= most, "{curves}");
            let again = Region::of(&fitted, Winding::NonZero, 0.002).area();
            assert!((again - whole).abs() < whole * 2e-3, "{again} {whole}");
        }
    }
}
