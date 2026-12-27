//! Where things settle while they are dragged: on the sides and middles of the others,
//! at as much from one as there is between two, and on the grid.

use kurbo::{Line, Point, Rect, Vec2};

/// What there is to settle on.
#[derive(Debug, Clone, Default)]
pub struct Targets {
    /// The boxes of the others.
    pub boxes: Vec<Rect>,
    /// Points of the others: knots, middles.
    pub points: Vec<Point>,
    /// The board.
    pub board: Rect,
    /// The step of the grid, when things settle on it.
    pub grid: Option<f64>,
}

/// What something settled on, to be drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Guide {
    /// A line through what is lined up.
    Line(Line),
    /// The room between two things, which is as much as another.
    Gap(Line),
}

/// How far to go to settle, and on what.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snap {
    /// How much further than the hand went.
    pub by: Vec2,
    /// What it settled on.
    pub guides: Vec<Guide>,
}

/// The nearest place to settle on along one axis so far.
struct Best {
    far: f64,
    by: f64,
    from_grid: bool,
}

impl Best {
    fn new(slack: f64) -> Self {
        Self {
            far: slack,
            by: 0.0,
            from_grid: true,
        }
    }

    fn try_to(&mut self, by: f64) {
        // Of two as near, the first stays.
        if by.abs() < self.far - 1e-9 || (self.from_grid && by.abs() <= self.far) {
            (self.far, self.by, self.from_grid) = (by.abs(), by, false);
        }
    }
}

/// A box, or its part along one axis: its start, middle and end.
fn three(r: Rect, down: bool) -> [f64; 3] {
    if down {
        [r.y0, r.center().y, r.y1]
    } else {
        [r.x0, r.center().x, r.x1]
    }
}

fn span(r: Rect, down: bool) -> (f64, f64) {
    if down { (r.y0, r.y1) } else { (r.x0, r.x1) }
}

fn overlap(a: (f64, f64), b: (f64, f64)) -> Option<f64> {
    let (from, to) = (a.0.max(b.0), a.1.min(b.1));
    (from <= to).then_some(f64::midpoint(from, to))
}

impl Targets {
    /// The places along one axis to settle on.
    fn places(&self, down: bool) -> Vec<f64> {
        let one = |p: &Point| if down { p.y } else { p.x };
        std::iter::once(&self.board)
            .chain(&self.boxes)
            .flat_map(|r| three(*r, down))
            .chain(self.points.iter().map(one))
            .collect()
    }

    fn grid(&self, own: &[f64]) -> f64 {
        let Some(step) = self.grid.filter(|s| *s > 0.0) else {
            return 0.0;
        };
        // The side that is nearest to a line of the grid settles on it.
        own.iter()
            .map(|v| (v / step).round() * step - v)
            .min_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(0.0)
    }

    /// Where `moved` settles, within `slack`. Only the sides in `own` count, which are
    /// its start, middle and end from side to side and from top to bottom.
    #[must_use]
    pub fn settle(&self, moved: Rect, own: [[bool; 3]; 2], slack: f64) -> Snap {
        let mut out = Snap::default();
        let whole = own == [[true; 3]; 2];
        for (axis, sides) in own.iter().enumerate() {
            let down = axis == 1;
            let mine: Vec<f64> = three(moved, down)
                .into_iter()
                .zip(sides)
                .filter_map(|(v, on)| on.then_some(v))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let mut best = Best::new(slack);
            for place in self.places(down) {
                for v in &mine {
                    best.try_to(place - v);
                }
            }
            if whole {
                for by in self.gaps(moved, down) {
                    best.try_to(by);
                }
            }
            let by = if best.from_grid {
                self.grid(&mine)
            } else {
                best.by
            };
            if down {
                out.by.y = by;
            } else {
                out.by.x = by;
            }
        }
        out.guides = self.guides(moved + out.by, own, whole);
        out
    }

    /// Where a point settles, within `slack`.
    #[must_use]
    pub fn settle_point(&self, at: Point, slack: f64) -> Snap {
        // Another point first: one that is near is what the hand looks for.
        let near = self
            .points
            .iter()
            .filter(|p| p.distance(at) <= slack)
            .min_by(|a, b| a.distance(at).total_cmp(&b.distance(at)));
        if let Some(p) = near {
            return Snap {
                by: *p - at,
                guides: Vec::new(),
            };
        }
        let one = [true, false, false];
        self.settle(Rect::from_points(at, at), [one, one], slack)
    }

    /// The boxes beside `moved` along one axis, in order.
    fn beside(&self, moved: Rect, down: bool) -> Vec<Rect> {
        let mut all: Vec<Rect> = self
            .boxes
            .iter()
            .filter(|r| overlap(span(**r, !down), span(moved, !down)).is_some())
            .copied()
            .collect();
        all.sort_by(|a, b| span(*a, down).0.total_cmp(&span(*b, down).0));
        all
    }

    /// How far `moved` is from being as far from a neighbour as two others are from
    /// each other, or in the middle of two.
    fn gaps(&self, moved: Rect, down: bool) -> Vec<f64> {
        let all = self.beside(moved, down);
        let (from, to) = span(moved, down);
        let mut out = Vec::new();
        for pair in all.windows(2) {
            let ((a0, a1), (b0, b1)) = (span(pair[0], down), span(pair[1], down));
            let gap = b0 - a1;
            if gap <= 0.0 {
                continue;
            }
            // After the second, before the first, and between them.
            out.push(b1 + gap - from);
            out.push(a0 - gap - to);
            if gap > to - from {
                out.push(f64::midpoint(a1, b0) - f64::midpoint(from, to));
            }
        }
        out
    }

    fn guides(&self, moved: Rect, own: [[bool; 3]; 2], whole: bool) -> Vec<Guide> {
        const SAME: f64 = 1e-6;
        let mut out = Vec::new();
        for (axis, sides) in own.iter().enumerate() {
            let down = axis == 1;
            let line = |at: f64, (from, to): (f64, f64)| {
                if down {
                    Line::new((from, at), (to, at))
                } else {
                    Line::new((at, from), (at, to))
                }
            };
            for (v, _) in three(moved, down).iter().zip(sides).filter(|(_, on)| **on) {
                let mut reach = span(moved, !down);
                let mut found = false;
                let mut take = |(from, to): (f64, f64)| {
                    reach = (reach.0.min(from), reach.1.max(to));
                    found = true;
                };
                for r in &self.boxes {
                    if three(*r, down).iter().any(|p| (p - v).abs() < SAME) {
                        take(span(*r, !down));
                    }
                }
                for p in &self.points {
                    let (own, other) = if down { (p.y, p.x) } else { (p.x, p.y) };
                    if (own - v).abs() < SAME {
                        take((other, other));
                    }
                }
                // The middle of the board is worth a line, and its sides are seen.
                if (three(self.board, down)[1] - v).abs() < SAME {
                    take(span(self.board, !down));
                }
                if found {
                    out.push(Guide::Line(line(*v, reach)));
                }
            }
            if !whole {
                continue;
            }
            let mut all = self.beside(moved, down);
            all.push(moved);
            all.sort_by(|a, b| span(*a, down).0.total_cmp(&span(*b, down).0));
            let gaps: Vec<(f64, f64, f64)> = all
                .windows(2)
                .filter_map(|p| {
                    let (from, to) = (span(p[0], down).1, span(p[1], down).0);
                    let at = overlap(span(p[0], !down), span(p[1], !down))?;
                    (to > from).then_some((from, to, at))
                })
                .collect();
            let i = all.iter().position(|r| *r == moved).unwrap_or(0);
            let mine = [i.checked_sub(1), Some(i)].into_iter().flatten();
            for g in mine.filter_map(|i| gaps.get(i)) {
                let same = gaps
                    .iter()
                    .filter(|o| ((o.1 - o.0) - (g.1 - g.0)).abs() < SAME);
                let same: Vec<_> = same.collect();
                if same.len() > 1 {
                    out.extend(same.iter().map(|(from, to, at)| {
                        Guide::Gap(if down {
                            Line::new((*at, *from), (*at, *to))
                        } else {
                            Line::new((*from, *at), (*to, *at))
                        })
                    }));
                    break;
                }
            }
        }
        out
    }
}

/// `way` turned to the nearest of `steps` directions round, as a line does while
/// Shift is held.
#[must_use]
pub fn straight(way: Vec2, steps: u32) -> Vec2 {
    let step = std::f64::consts::TAU / f64::from(steps.max(1));
    let angle = (way.atan2() / step).round() * step;
    let along = Vec2::from_angle(angle);
    along * way.dot(along)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [[bool; 3]; 2] = [[true; 3]; 2];

    fn targets(boxes: &[(f64, f64, f64, f64)]) -> Targets {
        Targets {
            boxes: boxes
                .iter()
                .map(|b| Rect::new(b.0, b.1, b.2, b.3))
                .collect(),
            board: Rect::new(0.0, 0.0, 1000.0, 1000.0),
            ..Targets::default()
        }
    }

    #[test]
    fn a_side_settles_on_the_nearest_and_says_where() {
        let t = targets(&[(100.0, 100.0, 150.0, 150.0)]);
        let snap = t.settle(Rect::new(103.0, 300.0, 143.0, 340.0), ALL, 4.0);
        // Its middle is two from the other's, and its left three.
        assert!((snap.by.x - 2.0).abs() < 1e-9 && snap.by.y.abs() < 1e-9);
        assert_eq!(
            snap.guides,
            [Guide::Line(Line::new((125.0, 100.0), (125.0, 340.0)))]
        );
        let far = t.settle(Rect::new(210.0, 300.0, 233.0, 340.0), ALL, 4.0);
        assert_eq!(far, Snap::default());
    }

    #[test]
    fn as_much_room_as_two_others_have_is_a_place() {
        let t = targets(&[(100.0, 0.0, 120.0, 20.0), (150.0, 2.0, 170.0, 22.0)]);
        let snap = t.settle(Rect::new(198.0, 5.0, 233.0, 31.0), ALL, 4.0);
        assert!((snap.by.x - 2.0).abs() < 1e-9, "{snap:?}");
        let gaps = snap.guides.iter().filter(|g| matches!(g, Guide::Gap(_)));
        assert_eq!(gaps.count(), 2);
    }

    #[test]
    fn the_grid_is_for_when_there_is_nothing_nearer() {
        let t = Targets {
            grid: Some(8.0),
            ..targets(&[(100.0, 100.0, 150.0, 150.0)])
        };
        let snap = t.settle_point(Point::new(50.0, 101.0), 4.0);
        assert_eq!(snap.by, Vec2::new(-2.0, -1.0));
    }

    #[test]
    fn a_line_is_held_to_its_directions() {
        let way = straight(Vec2::new(10.0, 1.0), 8);
        assert!((way - Vec2::new(10.0, 0.0)).hypot() < 1e-9);
    }
}
