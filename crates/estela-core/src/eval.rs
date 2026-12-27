//! From a board to what is drawn: every shape with its effects done, its groups put
//! together and its place found, as a flat list of painted paths.
//!
//! The sheet, a thumbnail, an SVG, a picture and byld all start from this list, so
//! they agree. What did not change since the last time is not worked out again: a
//! node is behind an `Arc`, and the same `Arc` is the same drawing.

use std::collections::HashMap;
use std::sync::Arc;

use kurbo::{Affine, BezPath, Point, Rect};

use crate::doc::{Board, Body, Id, Joint, Node};
use crate::geom::{self, Region, Winding};
use crate::letters::Letters;
use crate::motion;
use crate::paint::{Paint, Side, Stroke, Sweep};
use crate::shape::Shape;

/// One path and what it is painted with.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    /// The node it is of.
    pub node: Id,
    /// Where it goes.
    pub path: BezPath,
    /// How the parts of it that overlap are filled.
    pub winding: Winding,
    /// What it is filled with.
    pub fill: Paint,
    /// Its line.
    pub stroke: Option<Stroke>,
    /// How much of it is seen.
    pub opacity: f64,
    /// How far light goes round it.
    pub glow: f64,
    /// How far what it is painted with is turned from the way it was given.
    pub turned: f64,
    /// What it is seen through.
    pub clip: Option<Arc<BezPath>>,
}

impl Piece {
    /// One filled with `fill`.
    #[must_use]
    pub const fn new(node: Id, path: BezPath, fill: Paint) -> Self {
        Self {
            node,
            path,
            winding: Winding::NonZero,
            fill,
            stroke: None,
            opacity: 1.0,
            glow: 0.0,
            turned: 0.0,
            clip: None,
        }
    }

    /// Another of it, moved `by` and with so `much` of it.
    #[must_use]
    pub fn copied(&self, by: Affine, much: f64) -> Self {
        let size = by.determinant().abs().sqrt();
        let stroke = self.stroke.as_ref().map(|s| Stroke {
            width: s.width * size,
            dash: s.dash.map(|(a, b)| (a * size, b * size)),
            offset: s.offset * size,
            ..s.duplicate()
        });
        let [a, b, ..] = by.as_coeffs();
        Self {
            path: by * &self.path,
            stroke,
            fill: self.fill.duplicate(),
            opacity: self.opacity * much,
            glow: self.glow * size,
            turned: self.turned + b.atan2(a).to_degrees(),
            clip: self.clip.as_ref().map(|c| Arc::new(by * &**c)),
            ..*self
        }
    }

    /// A copy of this piece, sharing any clip path behind its `Arc`.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            node: self.node,
            path: copy_path(&self.path),
            winding: self.winding,
            fill: self.fill.duplicate(),
            stroke: self.stroke.as_ref().map(Stroke::duplicate),
            opacity: self.opacity,
            glow: self.glow,
            turned: self.turned,
            clip: self.clip.as_ref().map(Arc::clone),
        }
    }

    /// All it covers, its line included.
    #[must_use]
    pub fn region(&self, tolerance: f64) -> Region {
        let mut region = if self.fill.is_some() || self.stroke.is_none() {
            Region::of(&self.path, self.winding, tolerance)
        } else {
            Region::empty(tolerance)
        };
        if let Some(stroke) = self.stroke.as_ref().filter(|s| s.paint.is_some()) {
            region = region.with(&self.line_region(stroke, tolerance));
        }
        region
    }

    /// What its line covers.
    #[must_use]
    pub fn line_region(&self, stroke: &Stroke, tolerance: f64) -> Region {
        let closed = !Sub::is_open(&self.path);
        let side = if closed { stroke.side } else { Side::Center };
        let width = if side == Side::Center {
            stroke.width
        } else {
            stroke.width * 2.0
        };
        let dashed;
        let path = if let Some(dash) = stroke.dash {
            dashed = dashes(&self.path, dash, stroke.offset);
            &dashed
        } else {
            &self.path
        };
        let line = Region::stroked(path, width, stroke.cap, stroke.join, tolerance);
        match side {
            Side::Center => line,
            Side::Inside => line.within(&Region::of(&self.path, self.winding, tolerance)),
            Side::Outside => line.without(&Region::of(&self.path, self.winding, tolerance)),
        }
    }

    /// Makes it `region`, filled with what it was painted with.
    pub fn becomes(&mut self, region: &Region) {
        self.path = region.path();
        self.winding = Winding::NonZero;
        let line = self.stroke.take();
        if !self.fill.is_some() {
            if let Some(line) = line {
                self.fill = line.paint;
            }
        }
    }

    /// The box its paint goes over.
    #[must_use]
    pub fn bounds(&self) -> Option<Rect> {
        geom::bounds(&self.path)
    }

    /// The box round all of it that is seen, but for its light.
    #[must_use]
    pub fn reach(&self) -> Option<Rect> {
        let out = self.stroke.as_ref().map_or(0.0, |s| match s.side {
            Side::Center => s.width / 2.0,
            Side::Outside => s.width,
            Side::Inside => 0.0,
        });
        self.bounds().map(|b| b.inflate(out, out))
    }

    /// Whether a press at `at` is on it, with `slack` round it.
    #[must_use]
    pub fn is_at(&self, at: Point, slack: f64) -> bool {
        if !self
            .reach()
            .is_some_and(|b| b.inflate(slack, slack).contains(at))
        {
            return false;
        }
        if self
            .clip
            .as_ref()
            .is_some_and(|c| !geom::contains(c, Winding::NonZero, at))
        {
            return false;
        }
        if self.fill.is_some() && geom::contains(&self.path, self.winding, at) {
            return true;
        }
        let half = self.stroke.as_ref().map_or(0.0, |s| s.width / 2.0);
        geom::distance(&self.path, at) <= half + slack
    }
}

/// Whether some line of a path has two ends.
struct Sub;

impl Sub {
    fn is_open(path: &BezPath) -> bool {
        use kurbo::PathEl;
        let mut open = false;
        let mut drawn = false;
        for el in path.elements() {
            match el {
                PathEl::MoveTo(_) => {
                    open |= drawn;
                    drawn = false;
                }
                PathEl::ClosePath => drawn = false,
                _ => drawn = true,
            }
        }
        open || drawn
    }
}

/// The dashes of `path`.
#[must_use]
pub fn dashes(path: &BezPath, (on, off): (f64, f64), offset: f64) -> BezPath {
    if on + off <= 1e-6 || off <= 0.0 {
        return path.iter().collect();
    }
    kurbo::dash(path.iter(), offset, &[on.max(1e-6), off]).collect()
}

/// What a board is drawn with.
pub struct Evaluator {
    letters: Arc<Letters>,
    known: HashMap<Id, Known>,
    /// Which time this is, to forget what was not asked for in the last ones.
    turn: u64,
}

/// What a node was drawn as.
struct Known {
    node: Arc<Node>,
    tolerance: f64,
    pieces: Arc<Vec<Piece>>,
    seen: u64,
}

impl Evaluator {
    /// One that sets texts with `letters`.
    #[must_use]
    pub fn new(letters: Arc<Letters>) -> Self {
        Self {
            letters,
            known: HashMap::new(),
            turn: 0,
        }
    }

    /// The faces it sets texts with.
    #[must_use]
    pub fn letters(&self) -> &Arc<Letters> {
        &self.letters
    }

    /// How fine the polygons of `board` are.
    #[must_use]
    pub fn tolerance(board: &Board) -> f64 {
        geom::tolerance(board.width.max(board.height))
    }

    /// What each node at the top of `board` is drawn as, in order.
    pub fn board(&mut self, board: &Board) -> Vec<Arc<Vec<Piece>>> {
        let tolerance = Self::tolerance(board);
        self.turn += 1;
        let drawn = board
            .nodes
            .iter()
            .map(|node| self.node(node, tolerance))
            .collect();
        let turn = self.turn;
        // A pose that is played makes new nodes all the time, and the old ones are
        // not asked for again.
        self.known.retain(|_, k| k.seen + 600 > turn);
        drawn
    }

    /// What `node` is drawn as.
    pub fn node(&mut self, node: &Arc<Node>, tolerance: f64) -> Arc<Vec<Piece>> {
        let turn = self.turn;
        if let Some(known) = self.known.get_mut(&node.id) {
            if Arc::ptr_eq(&known.node, node) && known.tolerance.total_cmp(&tolerance).is_eq() {
                known.seen = turn;
                return Arc::clone(&known.pieces);
            }
        }
        let pieces = Arc::new(self.draw(node, tolerance));
        self.known.insert(
            node.id,
            Known {
                node: Arc::clone(node),
                tolerance,
                pieces: Arc::clone(&pieces),
                seen: turn,
            },
        );
        pieces
    }

    fn draw(&mut self, node: &Arc<Node>, tolerance: f64) -> Vec<Piece> {
        if node.hidden {
            return Vec::new();
        }
        let mut pieces = match &node.body {
            Body::Shape(shape) => {
                let path = match shape {
                    Shape::Text(text) => self.letters.outline(text),
                    other => other.path(),
                };
                vec![Piece {
                    winding: shape.winding(),
                    stroke: node.stroke.as_ref().map(Stroke::duplicate),
                    glow: node.glow,
                    ..Piece::new(node.id, path, node.fill.duplicate())
                }]
            }
            Body::Group { nodes, joint } => self.joined(node, nodes, *joint, tolerance),
        };
        if let Some(way) = placed(node, || {
            pieces.iter().map(Piece::bounds).fold(None, geom::joined)
        }) {
            pieces = pieces.iter().map(|p| p.copied(way, 1.0)).collect();
        }
        for effect in &node.effects {
            pieces = effect.apply(pieces, tolerance);
        }
        if (node.opacity - 1.0).abs() > 1e-9 {
            for piece in &mut pieces {
                piece.opacity *= node.opacity;
            }
        }
        // An effect made of nothing leaves nothing to draw.
        pieces.retain(|p| !p.path.is_empty() && p.opacity > 0.0);
        pieces
    }

    /// What a group is drawn as before it is turned.
    fn joined(
        &mut self,
        group: &Node,
        nodes: &[Arc<Node>],
        joint: Joint,
        tolerance: f64,
    ) -> Vec<Piece> {
        if let Joint::Blend(steps) = joint {
            return self.blended(nodes, steps, tolerance);
        }
        let drawn: Vec<_> = nodes.iter().map(|n| self.node(n, tolerance)).collect();
        let every = || drawn.iter().flat_map(|d| d.iter());
        match joint {
            Joint::None | Joint::Blend(_) => every().cloned().collect(),
            Joint::Mask => {
                let mut drawn = drawn.iter();
                let Some(mask) = drawn.next() else {
                    return Vec::new();
                };
                let mask = all_of(mask, tolerance);
                drawn
                    .flat_map(|d| d.iter())
                    .map(|piece| {
                        let seen = match &piece.clip {
                            Some(own) => Region::of(own, Winding::NonZero, tolerance).within(&mask),
                            None => mask.copy(),
                        };
                        Piece {
                            clip: Some(Arc::new(seen.path())),
                            ..piece.duplicate()
                        }
                    })
                    .collect()
            }
            _ => {
                let mut regions = drawn.iter().map(|d| all_of(d, tolerance));
                let Some(first) = regions.next() else {
                    return Vec::new();
                };
                let region = regions.fold(first, |all, one| match joint {
                    Joint::Subtract => all.without(&one),
                    Joint::Intersect => all.within(&one),
                    Joint::Exclude => all.either(&one),
                    _ => all.with(&one),
                });
                let region = match joint {
                    Joint::Melt(radius) => region.melted(radius),
                    _ => region,
                };
                if region.is_empty() {
                    return Vec::new();
                }
                // Its own paint, or the one of what is at its back.
                let first = every().next();
                let own = group.fill.is_some() || group.stroke.is_some();
                let fill = if own {
                    group.fill.duplicate()
                } else {
                    first.map_or(Paint::None, |p| {
                        let line = || p.stroke.as_ref().map(|s| s.paint.duplicate());
                        if p.fill.is_some() {
                            p.fill.duplicate()
                        } else {
                            line().unwrap_or_default()
                        }
                    })
                };
                vec![Piece {
                    stroke: group.stroke.as_ref().map(Stroke::duplicate),
                    glow: group.glow.max(first.map_or(0.0, |p| p.glow)),
                    ..Piece::new(group.id, region.path(), fill)
                }]
            }
        }
    }

    /// The first of `nodes`, the last, and `steps` between them.
    fn blended(&mut self, nodes: &[Arc<Node>], steps: u32, tolerance: f64) -> Vec<Piece> {
        let (Some(first), Some(last)) = (nodes.first(), nodes.last()) else {
            return Vec::new();
        };
        let mut pieces: Vec<Piece> = self.node(first, tolerance).to_vec();
        if nodes.len() > 1 {
            for i in 1..=steps.min(400) {
                let t = f64::from(i) / f64::from(steps + 1);
                let between = Arc::new(motion::mixed(first, last, t));
                pieces.extend(self.draw(&between, tolerance));
            }
            pieces.extend(self.node(last, tolerance).iter().cloned());
        }
        pieces
    }

    /// The box round `node` as it is drawn before it is turned, and the way it is
    /// turned.
    pub fn frame(&mut self, node: &Arc<Node>, tolerance: f64) -> Option<(Rect, Affine)> {
        let bounds = self.flat_bounds(node, tolerance)?;
        let way = placed(node, || Some(bounds)).unwrap_or_default();
        Some((bounds, way))
    }

    /// The box round `node` as if nothing turned it and it had no effects.
    fn flat_bounds(&mut self, node: &Arc<Node>, tolerance: f64) -> Option<Rect> {
        match &node.body {
            Body::Shape(Shape::Text(text)) => {
                // A text's box is its lines', so it does not jump with each letter.
                Some(self.letters.bounds(text))
            }
            Body::Shape(shape) => geom::bounds(&shape.path()),
            Body::Group { nodes, .. } => nodes
                .iter()
                .filter(|n| !n.hidden)
                .map(|n| {
                    let pieces = self.node(n, tolerance);
                    pieces.iter().map(Piece::bounds).fold(None, geom::joined)
                })
                .fold(None, geom::joined),
        }
    }
}

/// A copy of `path`.
pub(crate) fn copy_path(path: &BezPath) -> BezPath {
    path.elements().iter().copied().collect()
}

/// All that `pieces` cover.
fn all_of(pieces: &[Piece], tolerance: f64) -> Region {
    pieces.iter().fold(Region::empty(tolerance), |all, p| {
        all.with(&p.region(tolerance))
    })
}

/// How `node` is turned and made larger, or `None` when it is as it was drawn.
fn placed(node: &Node, bounds: impl FnOnce() -> Option<Rect>) -> Option<Affine> {
    let turned = node.turn.rem_euclid(360.0).abs() > 1e-9;
    let sized = (node.scale - 1.0).abs() > 1e-9;
    if !turned && !sized {
        return None;
    }
    let pivot = node.pivot.or_else(|| bounds().map(|b| b.center()))?;
    Some(
        Affine::rotate_about(node.turn.to_radians(), pivot)
            * Affine::scale_about(node.scale, pivot),
    )
}

/// The rings of a light that goes `far` round something, the widest first: how wide a
/// line round its edge is, and how much of the colour it has. All of them over each
/// other fade out as a light does, whether they are `count` few or many.
pub fn rings(far: f64, count: u32) -> impl Iterator<Item = (f64, f64)> {
    let count = count.max(1);
    // What is to be seen at a share of the way out.
    let seen = |t: f64| 0.55 * (1.0 - t).powi(2);
    (0..count).map(move |i| {
        let out = |i: u32| 1.0 - f64::from(i) / f64::from(count);
        let inside = 0.5 / f64::from(count);
        let before = if i == 0 {
            0.0
        } else {
            seen(out(i - 1) - inside)
        };
        let share = 1.0 - (1.0 - seen(out(i) - inside)) / (1.0 - before);
        (far * 2.0 * out(i), share)
    })
}

/// How many rings a light `far` pixels wide needs for no eye to find one.
#[must_use]
pub fn ring_count(far: f64) -> u32 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "held between 6 and 32"
    )]
    let count = (far / 2.5).clamp(6.0, 32.0) as u32;
    count
}

/// Points along a line, or along a dash of one, each with how far along the whole line
/// it is, from 0 to 1.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ribbon {
    /// The points. One is on every border of a part.
    pub points: Vec<(Point, f64)>,
    /// Whether the last is the first again, with all of the line between them.
    pub closed: bool,
}

/// How far a line with a dash goes on, piece by piece, over `whole` of its length. The
/// last goes over the end when it is one with the first.
fn spans(whole: f64, closed: bool, dash: Option<((f64, f64), f64)>) -> Vec<(f64, f64)> {
    let Some(((on, off), offset)) = dash.filter(|((on, off), _)| on + off > 1e-6 && *off > 0.0)
    else {
        return vec![(0.0, whole)];
    };
    let (on, turn) = (on.max(1e-6), on.max(1e-6) + off);
    let mut from = -offset.rem_euclid(turn);
    let mut out = Vec::new();
    while from < whole {
        let (a, b) = (from.max(0.0), (from + on).min(whole));
        if b > a {
            out.push((a, b));
        }
        from += turn;
    }
    let meets = |a: &(f64, f64), b: &(f64, f64)| a.0 <= 0.0 && b.1 >= whole;
    if closed
        && out.len() > 1
        && out
            .first()
            .zip(out.last())
            .is_some_and(|(a, b)| meets(a, b))
    {
        let (_, more) = out.remove(0);
        if let Some(last) = out.last_mut() {
            last.1 += more;
        }
    }
    out
}

/// `path` as ribbons cut in `parts` along each of its lines, one for each dash.
#[must_use]
pub fn ribbons(
    path: &BezPath,
    dash: Option<((f64, f64), f64)>,
    parts: u32,
    tolerance: f64,
) -> Vec<Ribbon> {
    let mut out = Vec::new();
    for line in geom::flatten(path, tolerance) {
        let mut points = line.points;
        if line.closed {
            points.extend(points.first().copied());
        }
        let mut far = Vec::with_capacity(points.len());
        let mut whole = 0.0;
        for (i, p) in points.iter().enumerate() {
            whole += if i == 0 {
                0.0
            } else {
                p.distance(points[i - 1])
            };
            far.push(whole);
        }
        if whole <= 0.0 {
            continue;
        }
        let step = whole / f64::from(parts.max(1));
        let place = |s: f64| {
            let s = if s > whole { s - whole } else { s };
            let i = far.partition_point(|f| *f < s).clamp(1, points.len() - 1);
            let t = (s - far[i - 1]) / (far[i] - far[i - 1]).max(1e-12);
            points[i - 1].lerp(points[i], t.clamp(0.0, 1.0))
        };
        let around = if line.closed { 2 } else { 1 };
        for (a, b) in spans(whole, line.closed, dash) {
            // The corners of the line and the borders of the parts that are in it.
            let turns = (0..around).flat_map(|k| far.iter().map(move |f| f + whole * f64::from(k)));
            let borders = (0..=parts * around).map(|i| step * f64::from(i));
            let mut at: Vec<f64> = turns.chain(borders).filter(|s| *s > a && *s < b).collect();
            at.extend([a, b]);
            at.sort_unstable_by(f64::total_cmp);
            at.dedup_by(|b, a| *b - *a < whole * 1e-7);
            out.push(Ribbon {
                points: at.into_iter().map(|s| (place(s), s / whole)).collect(),
                closed: line.closed && dash.is_none(),
            });
        }
    }
    out
}

/// A line with a ramp along it, as short parts of one colour each. The second of a part
/// is where on the ramp it is.
#[must_use]
pub fn along(
    path: &BezPath,
    dash: Option<((f64, f64), f64)>,
    parts: u32,
    tolerance: f64,
) -> Vec<(BezPath, f64)> {
    let count = f64::from(parts.max(1));
    let part_of = |a: f64, b: f64| (f64::midpoint(a, b) * count).floor();
    let mut out: Vec<(BezPath, f64)> = Vec::new();
    let mut run: Vec<Point> = Vec::new();
    for ribbon in ribbons(path, dash, parts, tolerance) {
        let mut now = None;
        let mut end = |run: &mut Vec<Point>, part: Option<f64>| {
            if let Some(part) = part {
                let path = geom::fit_line(run, tolerance);
                out.push((path, ((part + 0.5) / count).fract()));
            }
            run.clear();
        };
        for pair in ribbon.points.windows(2) {
            let ((a, s), (b, t)) = (pair[0], pair[1]);
            let part = Some(part_of(s, t));
            if now != part {
                end(&mut run, now);
                now = part;
                run.push(a);
            }
            run.push(b);
        }
        end(&mut run, now);
    }
    out
}

/// Whether a gradient goes along the line and not over the box.
#[must_use]
pub fn goes_along(paint: &Paint) -> bool {
    matches!(paint, Paint::Gradient(g) if g.sweep == Sweep::Along)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::{Effect, Kind};
    use crate::paint::{Ink, Rgba};
    use kurbo::Vec2;

    fn ink() -> Paint {
        Paint::Flat(Ink::Own(Rgba::BLACK))
    }

    pub(super) fn square(id: Id, x: f64, y: f64, side: f64) -> Arc<Node> {
        let rect = Rect::new(x, y, x + side, y + side);
        let shape = Shape::Rect {
            rect,
            radii: [0.0; 4],
            smooth: 0.0,
        };
        Arc::new(Node {
            fill: ink(),
            ..Node::new(id, "Box", Body::Shape(shape))
        })
    }

    fn group(joint: Joint, nodes: Vec<Arc<Node>>) -> Arc<Node> {
        Arc::new(Node::new(100, "Group", Body::Group { nodes, joint }))
    }

    fn evaluator() -> Evaluator {
        Evaluator::new(Arc::new(Letters::default()))
    }

    fn area(pieces: &[Piece]) -> f64 {
        all_of(pieces, 0.01).area()
    }

    #[test]
    fn a_line_with_a_ramp_is_cut_in_even_parts() {
        let path = BezPath::from_svg("M0 0H96V96").unwrap();
        let parts = along(&path, None, 96, 0.01);
        assert_eq!(parts.len(), 96);
        assert!((parts[0].1 - 1.0 / 192.0).abs() < 1e-9);
        let whole: f64 = parts.iter().map(|(p, _)| geom::length(p)).sum();
        assert!((whole - 192.0).abs() < 1e-6, "{whole}");
    }

    #[test]
    fn a_dashed_line_keeps_its_ramp_and_its_last_dash_goes_on_as_the_first() {
        let path = BezPath::from_svg("M0 0H40V40H0Z").unwrap();
        let of = |offset| ribbons(&path, Some(((10.0, 10.0), offset)), 16, 0.01);
        assert_eq!(of(0.0).len(), 8);
        let turned = of(5.0);
        assert_eq!(turned.len(), 8, "the two halves at the start are one");
        let last = &turned[7];
        assert!(last.points.first().unwrap().1 < 1.0 && last.points.last().unwrap().1 > 1.0);
        let parts = along(&path, Some(((10.0, 10.0), 5.0)), 16, 0.01);
        let long: f64 = parts.iter().map(|(p, _)| geom::length(p)).sum();
        assert!((long - 80.0).abs() < 1e-6, "{long}");
        assert!(parts.iter().all(|(_, t)| (0.0..1.0).contains(t)));
    }

    #[test]
    fn a_light_fades_out_alike_with_few_rings_and_with_many() {
        let seen = |count| rings(10.0, count).fold(0.0, |seen, (_, a)| seen + a * (1.0 - seen));
        assert!((seen(6) - seen(32)).abs() < 0.08);
        assert!(rings(10.0, 32).all(|(_, a)| a > 0.0 && a < 0.08));
        assert!(
            rings(10.0, 8)
                .next()
                .is_some_and(|(wide, _)| (wide - 20.0).abs() < 1e-9)
        );
    }

    #[test]
    fn a_group_is_put_together_as_it_says() {
        let two = || vec![square(1, 0.0, 0.0, 10.0), square(2, 5.0, 0.0, 10.0)];
        let mut e = evaluator();
        for (joint, expected) in [
            (Joint::Union, 150.0),
            (Joint::Subtract, 50.0),
            (Joint::Intersect, 50.0),
            (Joint::Exclude, 100.0),
        ] {
            let pieces = e.node(&group(joint, two()), 0.01);
            assert_eq!(pieces.len(), 1, "{joint:?}");
            assert!((area(&pieces) - expected).abs() < 0.1, "{joint:?}");
            assert_eq!(pieces[0].fill, ink(), "the paint of what is at its back");
        }
        assert_eq!(e.node(&group(Joint::None, two()), 0.01).len(), 2);
        let seen = e.node(&group(Joint::Mask, two()), 0.01);
        assert_eq!(seen.len(), 1);
        let clip = seen[0].clip.as_ref().unwrap();
        assert!((clip.bounding_box().x1 - 10.0).abs() < 1e-6);
    }

    use kurbo::Shape as _;

    #[test]
    fn a_blend_goes_from_one_to_the_other() {
        let nodes = vec![square(1, 0.0, 0.0, 10.0), square(2, 100.0, 0.0, 30.0)];
        let pieces = evaluator().node(&group(Joint::Blend(3), nodes), 0.01);
        let wide: Vec<f64> = pieces
            .iter()
            .map(|p| p.path.bounding_box().width().round())
            .collect();
        assert_eq!(wide, [10.0, 15.0, 20.0, 25.0, 30.0]);
    }

    #[test]
    fn a_node_turns_about_its_middle_and_its_effects_come_after() {
        let turned_square = || Node {
            turn: 45.0,
            fill: ink(),
            ..Node::new(
                1,
                "Box",
                Body::Shape(Shape::Rect {
                    rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                    radii: [0.0; 4],
                    smooth: 0.0,
                }),
            )
        };
        let mut e = evaluator();
        let bounds = |pieces: &[Piece]| pieces[0].path.bounding_box();
        let one = Arc::new(turned_square());
        let diagonal = 10.0 * 2.0_f64.sqrt();
        assert!((bounds(&e.node(&one, 0.01)).width() - diagonal).abs() < 1e-6);
        let mut node = turned_square();
        node.effects.push(Effect::new(Kind::Grid, Point::ZERO));
        let many = e.node(&Arc::new(node), 0.01);
        assert_eq!(many.len(), 9);
        assert!(
            (bounds(&many[1..]).x0 - bounds(&many).x0 - 24.0).abs() < 1e-6,
            "along the board"
        );
    }

    #[test]
    fn what_did_not_change_is_not_drawn_again() {
        let mut e = evaluator();
        let mut board = Board::new(9, "A", 100.0, 100.0);
        board.nodes = vec![square(1, 0.0, 0.0, 10.0), square(2, 20.0, 0.0, 10.0)];
        let first = e.board(&board);
        assert!(board.change(2, |n| n.shift(Vec2::new(1.0, 0.0))));
        let second = e.board(&board);
        assert!(Arc::ptr_eq(&first[0], &second[0]));
        assert!(!Arc::ptr_eq(&first[1], &second[1]));
    }

    #[test]
    fn a_line_can_be_inside_of_its_shape() {
        let mut piece = Piece::new(1, Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.1), Paint::None);
        let mut stroke = Stroke::new(Ink::Own(Rgba::BLACK), 1.0);
        stroke.side = Side::Inside;
        piece.stroke = Some(stroke.duplicate());
        assert!((piece.region(0.01).area() - 36.0).abs() < 0.05);
        assert!(piece.is_at(Point::new(0.3, 5.0), 0.0) && !piece.is_at(Point::new(5.0, 5.0), 0.0));
        stroke.dash = Some((2.0, 2.0));
        piece.stroke = Some(stroke);
        assert!(piece.region(0.01).parts(0.01).0 > 6);
    }
}
