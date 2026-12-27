//! Working on the knots of a path.

use kurbo::{ParamCurve, Point, Vec2};

use crate::session::KnotAt;
use crate::shape::{Knot, Sub, Tie};

/// Which of the two handles of a knot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    /// The one the line comes in by.
    Before,
    /// The one it leaves by.
    After,
}

/// Moves `knots` `by`, their handles with them.
pub fn shift(subs: &mut [Sub], knots: &[KnotAt], by: Vec2) {
    for (s, k) in knots {
        if let Some(knot) = subs.get_mut(*s).and_then(|s| s.knots.get_mut(*k)) {
            knot.at += by;
        }
    }
}

/// Puts a handle of a knot at `to`, and the other where the way they are tied has it.
/// With `alone` the other stays, and the knot is a corner from then on.
pub fn pull(subs: &mut [Sub], (s, k): KnotAt, hand: Hand, to: Point, alone: bool) {
    let Some(knot) = subs.get_mut(s).and_then(|s| s.knots.get_mut(k)) else {
        return;
    };
    let way = to - knot.at;
    let (own, other) = match hand {
        Hand::Before => (&mut knot.before, &mut knot.after),
        Hand::After => (&mut knot.after, &mut knot.before),
    };
    *own = way;
    if alone {
        knot.tie = Tie::Corner;
        return;
    }
    let long = way.hypot();
    if long < 1e-9 {
        return;
    }
    match knot.tie {
        Tie::Corner => {}
        Tie::Smooth => *other = -way / long * other.hypot(),
        Tie::Even => *other = -way,
    }
}

/// Bends the side after a knot so that it goes through `to` where it was at `t`.
pub fn bend(subs: &mut [Sub], (s, k): KnotAt, t: f64, to: Point) {
    let Some(sub) = subs.get_mut(s) else { return };
    let count = sub.knots.len();
    let Some(side) = sub.side(k) else { return };
    let next = (k + 1) % count;
    let t = t.clamp(0.05, 0.95);
    let from = side.eval(t);
    let by = to - from;
    // Shared between the two handles by how near each end is.
    let u = 1.0 - t;
    let (a, b) = (3.0 * u * u * t, 3.0 * u * t * t);
    let k0 = by * a / (a * a + b * b);
    let k1 = by * b / (a * a + b * b);
    let cubic = side.to_cubic();
    let (p0, p3) = (cubic.p0, cubic.p3);
    let (h0, h1) = (cubic.p1 + k0 - p0, cubic.p2 + k1 - p3);
    for (i, after, way) in [(k, true, h0), (next, false, h1)] {
        let knot = &mut sub.knots[i];
        knot.round = 0.0;
        let (own, other) = if after {
            (&mut knot.after, &mut knot.before)
        } else {
            (&mut knot.before, &mut knot.after)
        };
        *own = way;
        // What was one line stays one.
        let long = way.hypot();
        if knot.tie != Tie::Corner && long > 1e-9 {
            *other = -way / long * other.hypot();
        }
    }
}

/// Puts a knot on the side after `k`, at `t` of it, with the line as it was. Gives
/// which it is.
pub fn add(subs: &mut [Sub], (s, k): KnotAt, t: f64) -> Option<KnotAt> {
    let sub = subs.get_mut(s)?;
    let side = sub.side(k)?;
    let count = sub.knots.len();
    let next = (k + 1) % count;
    if let kurbo::PathSeg::Line(line) = side {
        sub.knots.insert(k + 1, Knot::corner(line.eval(t)));
        return Some((s, k + 1));
    }
    let whole = side.to_cubic();
    let (a, b) = (whole.subsegment(0.0..t), whole.subsegment(t..1.0));
    sub.knots[k].after = a.p1 - a.p0;
    sub.knots[next].before = b.p2 - b.p3;
    let knot = Knot {
        before: a.p2 - a.p3,
        after: b.p1 - b.p0,
        tie: Tie::Smooth,
        ..Knot::corner(a.p3)
    };
    sub.knots.insert(k + 1, knot);
    Some((s, k + 1))
}

/// Takes `knots` off. A line left with one knot goes too. With `cut` the line is open
/// where a knot was.
pub fn remove(subs: &mut Vec<Sub>, knots: &[KnotAt], cut: bool) {
    let mut out: Vec<Sub> = Vec::new();
    for (s, sub) in std::mem::take(subs).into_iter().enumerate() {
        let gone = |k: usize| knots.contains(&(s, k));
        if !(0..sub.knots.len()).any(gone) {
            out.push(sub);
            continue;
        }
        if !cut {
            let left: Vec<Knot> = sub
                .knots
                .into_iter()
                .enumerate()
                .filter(|(k, _)| !gone(*k))
                .map(|(_, knot)| knot)
                .collect();
            out.push(Sub {
                closed: sub.closed && left.len() > 1,
                knots: left,
            });
            continue;
        }
        let count = sub.knots.len();
        let first = (0..count).find(|k| gone(*k)).unwrap_or(0);
        let order: Vec<usize> = if sub.closed {
            (1..=count).map(|i| (first + i) % count).collect()
        } else {
            (0..count).collect()
        };
        let mut part = Vec::new();
        for k in order {
            if gone(k) {
                out.push(Sub {
                    knots: std::mem::take(&mut part),
                    closed: false,
                });
            } else {
                part.push(sub.knots[k]);
            }
        }
        out.push(Sub {
            knots: part,
            closed: false,
        });
    }
    out.retain(|s| s.knots.len() > 1);
    *subs = out;
}

/// Opens the line at a knot, which becomes its two ends.
pub fn open(subs: &mut Vec<Sub>, (s, k): KnotAt) {
    let Some(sub) = subs.get_mut(s) else { return };
    let Some(knot) = sub.knots.get(k).copied() else {
        return;
    };
    if sub.closed {
        sub.knots.rotate_left(k);
        sub.closed = false;
        sub.knots.push(Knot {
            after: Vec2::ZERO,
            tie: Tie::Corner,
            ..knot
        });
        sub.knots[0].before = Vec2::ZERO;
        sub.knots[0].tie = Tie::Corner;
    } else if k > 0 && k + 1 < sub.knots.len() {
        let rest = sub.knots.split_off(k);
        sub.knots.push(knot);
        subs.insert(
            s + 1,
            Sub {
                knots: rest,
                closed: false,
            },
        );
    }
}

/// Ties the handles of `knots`, giving some to those that have none and need them, and
/// taking them from those that are to be corners.
pub fn tie(subs: &mut [Sub], knots: &[KnotAt], tie: Tie) {
    for &(s, k) in knots {
        let Some(sub) = subs.get_mut(s) else { continue };
        let count = sub.knots.len();
        let closed = sub.closed;
        let near = |i: Option<usize>| i.and_then(|i| sub.knots.get(i)).map(|k| k.at);
        let before = near(if k > 0 {
            Some(k - 1)
        } else {
            closed.then(|| count - 1)
        });
        let after = near(if k + 1 < count {
            Some(k + 1)
        } else {
            closed.then_some(0)
        });
        let Some(knot) = sub.knots.get_mut(k) else {
            continue;
        };
        knot.tie = tie;
        if tie == Tie::Corner {
            (knot.before, knot.after) = (Vec2::ZERO, Vec2::ZERO);
            continue;
        }
        knot.round = 0.0;
        let at = knot.at;
        // Along the line between its two neighbours, a third of the way to each.
        let way = match (before, after) {
            (Some(a), Some(b)) => b - a,
            (Some(a), None) => at - a,
            (None, Some(b)) => b - at,
            (None, None) => continue,
        };
        let long = way.hypot();
        if long < 1e-9 {
            continue;
        }
        let way = way / long;
        let far = |p: Option<Point>| p.map_or(0.0, |p| p.distance(at) / 3.0);
        let (mut a, mut b) = (far(before), far(after));
        if knot.before.hypot() > 1e-9 && knot.after.hypot() > 1e-9 {
            (a, b) = (knot.before.hypot(), knot.after.hypot());
        }
        if tie == Tie::Even {
            let even = if before.is_some() && after.is_some() {
                f64::midpoint(a, b)
            } else {
                a.max(b)
            };
            (a, b) = (even, even);
        }
        (knot.before, knot.after) = (-way * a, way * b);
    }
}

/// Rounds `knots` that are corners by `radius`.
pub fn round(subs: &mut [Sub], knots: &[KnotAt], radius: f64) {
    for (s, k) in knots {
        if let Some(knot) = subs.get_mut(*s).and_then(|s| s.knots.get_mut(*k)) {
            knot.round = radius.max(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom;
    use kurbo::BezPath;

    fn subs(svg: &str) -> Vec<Sub> {
        Sub::all_of(&BezPath::from_svg(svg).unwrap())
    }

    fn length(subs: &[Sub]) -> f64 {
        let mut path = BezPath::new();
        for sub in subs {
            sub.draw(&mut path);
        }
        geom::length(&path)
    }

    #[test]
    fn a_knot_put_on_a_line_does_not_move_it() {
        let mut line = subs("M0 0C0 20 40 20 40 0H80");
        let was = length(&line);
        assert_eq!(add(&mut line, (0, 0), 0.3), Some((0, 1)));
        assert_eq!(add(&mut line, (0, 2), 0.5), Some((0, 3)));
        assert_eq!(line[0].knots.len(), 5);
        assert!((length(&line) - was).abs() < 1e-3);
        remove(&mut line, &[(0, 1), (0, 3)], false);
        assert_eq!(line[0].knots.len(), 3);
    }

    #[test]
    fn a_side_goes_where_it_is_bent_to() {
        let mut line = subs("M0 0H30");
        bend(&mut line, (0, 0), 0.5, Point::new(15.0, 10.0));
        let at = line[0].side(0).unwrap().eval(0.5);
        assert!(at.distance(Point::new(15.0, 10.0)) < 1e-9);
    }

    #[test]
    fn handles_go_as_they_are_tied() {
        let mut line = subs("M0 0L10 10L20 0");
        tie(&mut line, &[(0, 1)], Tie::Smooth);
        let knot = line[0].knots[1];
        assert!(knot.after.y.abs() < 1e-9 && knot.after.x > 0.0);
        pull(
            &mut line,
            (0, 1),
            Hand::After,
            Point::new(10.0, 16.0),
            false,
        );
        let knot = line[0].knots[1];
        assert!(knot.before.x.abs() < 1e-9 && knot.before.y < 0.0);
        pull(&mut line, (0, 1), Hand::Before, Point::new(4.0, 10.0), true);
        assert_eq!(line[0].knots[1].after, Vec2::new(0.0, 6.0));
        assert_eq!(line[0].knots[1].tie, Tie::Corner);
    }

    #[test]
    fn a_closed_line_opens_where_it_is_cut() {
        let mut square = subs("M0 0H10V10H0Z");
        open(&mut square, (0, 2));
        assert!(!square[0].closed && square[0].knots.len() == 5);
        assert!((length(&square) - 40.0).abs() < 1e-6);
        open(&mut square, (0, 2));
        assert_eq!(square.len(), 2);
        let mut square = subs("M0 0H10V10H0Z");
        remove(&mut square, &[(0, 1)], true);
        assert!((length(&square) - 20.0).abs() < 1e-6 && square.len() == 1);
    }
}
