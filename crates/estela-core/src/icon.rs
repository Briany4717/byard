//! An icon: lines that melt into one shape, at any weight, with the one part that can
//! take a light (RFC-0091 §2).

use kurbo::{Point, Rect};

use crate::doc::{Board, Family, Role};
use crate::eval::{Evaluator, Piece};
use crate::geom::{self, Region, Winding};

/// The weights an icon is drawn at, light to heavy.
pub const WEIGHTS: [f64; 6] = [200.0, 300.0, 400.0, 500.0, 600.0, 700.0];

/// How much wider a line is for each hundred of weight, as a share of its width.
const BY_WEIGHT: f64 = 0.19;

/// An icon before a weight is chosen.
#[derive(Clone)]
pub struct Icon {
    /// Its lines, melted at the regular weight.
    ink: Region,
    /// The drops the lines keep clear of.
    clear: Region,
    /// The drops that are joined to them.
    joined: Region,
    stroke: f64,
    moat: f64,
}

/// An icon at a weight.
#[derive(Clone)]
pub struct Drawn {
    /// Its lines.
    pub ink: Region,
    /// Its drop.
    pub drop: Region,
}

impl Drawn {
    /// Both, as it is with one colour.
    #[must_use]
    pub fn whole(&self) -> Region {
        self.ink.clone().with(&self.drop)
    }
}

/// Something of an icon that may not read well.
#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    /// Where it is.
    pub at: Point,
    /// What it is.
    pub says: &'static str,
}

/// All the pieces of a node as one, each grown to its line.
fn of(pieces: &[Piece], tolerance: f64) -> Region {
    pieces.iter().fold(Region::empty(tolerance), |all, piece| {
        let mut region = piece.region(tolerance);
        if let Some(clip) = &piece.clip {
            region = region.within(&Region::of(clip, Winding::NonZero, tolerance));
        }
        all.with(&region)
    })
}

impl Icon {
    /// The one drawn on `board`.
    pub fn of(evaluator: &mut Evaluator, board: &Board, family: &Family) -> Self {
        let tolerance = Evaluator::tolerance(board);
        let empty = || Region::empty(tolerance);
        let (mut ink, mut clear, mut joined) = (empty(), empty(), empty());
        // The part of the first line's body a drop is cut from: with its line for the
        // drop, and without for the ink.
        let mut body: Option<(Region, Region)> = None;
        for node in &board.nodes {
            let pieces = evaluator.node(node, tolerance);
            if pieces.is_empty() {
                continue;
            }
            match node.role {
                Role::Line => {
                    if body.is_none() {
                        let bare = pieces.iter().fold(empty(), |all, p| {
                            all.with(&Region::of(&p.path, p.winding, tolerance))
                        });
                        body = Some((bare.clone().with(&of(&pieces, tolerance)), bare));
                    }
                    ink = ink.with(&of(&pieces, tolerance));
                }
                Role::Drop => clear = clear.with(&of(&pieces, tolerance)),
                Role::Joined => {
                    let drop = of(&pieces, tolerance);
                    ink = ink.with(&drop);
                    joined = joined.with(&drop);
                }
                Role::Inside => {
                    let shape = pieces.iter().fold(empty(), |all, p| {
                        all.with(&Region::of(&p.path, p.winding, tolerance))
                    });
                    if let Some((whole, bare)) = &body {
                        ink = ink.with(&shape.clone().within(bare));
                        joined = joined.with(&shape.within(whole));
                    }
                }
            }
        }
        Self {
            ink: ink.melted(family.melt),
            clear,
            joined,
            stroke: family.stroke,
            moat: family.moat,
        }
    }

    /// Whether it has nothing drawn.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ink.is_empty() && self.clear.is_empty() && self.joined.is_empty()
    }

    /// Whether it has a drop.
    #[must_use]
    pub fn has_drop(&self) -> bool {
        !self.clear.is_empty() || !self.joined.is_empty()
    }

    /// It at `weight`, which is held between the first and the last of [`WEIGHTS`].
    #[must_use]
    pub fn at(&self, weight: f64) -> Drawn {
        let weight = weight.clamp(WEIGHTS[0], WEIGHTS[WEIGHTS.len() - 1]);
        let by = self.stroke * BY_WEIGHT * (weight - 400.0) / 100.0 / 2.0;
        let mut ink = self.ink.clone().grown(by);
        let mut drop = self.joined.clone().grown(by);
        if !self.clear.is_empty() {
            let clear = self.clear.clone().grown(by);
            ink = ink.without(&clear.clone().grown(self.moat));
            drop = drop.with(&clear);
        }
        Drawn { ink, drop }
    }

    /// What of it may not read well, in a grid of `side`.
    #[must_use]
    pub fn warnings(&self, side: Rect) -> Vec<Warning> {
        let mut out = Vec::new();
        let (regular, heavy) = (self.at(400.0).whole(), self.at(700.0).whole());
        let Some(bounds) = heavy.bounds() else {
            return out;
        };
        let least = (self.stroke / 4.0).powi(2);
        if bounds.union(side).area() > side.area() * 1.001 {
            let far = Point::new(
                if side.x0 - bounds.x0 > bounds.x1 - side.x1 {
                    bounds.x0
                } else {
                    bounds.x1
                },
                if side.y0 - bounds.y0 > bounds.y1 - side.y1 {
                    bounds.y0
                } else {
                    bounds.y1
                },
            );
            out.push(Warning {
                at: far,
                says: "Goes past its square at 700",
            });
        }
        // A gap that is not there once every edge has come a quarter of a unit nearer.
        let near = heavy.clone().melted(0.25);
        if near.parts(least) != heavy.parts(least) || heavy.parts(least) != regular.parts(least) {
            let filled = if near.parts(least) == heavy.parts(least) {
                heavy.clone().without(&regular)
            } else {
                near.without(&heavy)
            };
            let largest = filled
                .shapes()
                .iter()
                .filter_map(|shape| {
                    let ring = shape.first()?;
                    let area: f64 = (0..ring.len())
                        .map(|i| (ring[i], ring[(i + 1) % ring.len()]))
                        .map(|(a, b)| a[0].mul_add(b[1], -(a[1] * b[0])) / 2.0)
                        .sum();
                    #[allow(clippy::cast_precision_loss, reason = "points of a ring")]
                    let count = ring.len().max(1) as f64;
                    let sum = ring
                        .iter()
                        .fold((0.0, 0.0), |s, p| (s.0 + p[0], s.1 + p[1]));
                    Some((area.abs(), Point::new(sum.0 / count, sum.1 / count)))
                })
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, at)) = largest {
                out.push(Warning {
                    at,
                    says: "A gap closes at 700",
                });
            }
        }
        // Whoever drops something on lines can leave a crumb of them on its own.
        let crumb = self.at(400.0).ink.shapes().iter().find_map(|shape| {
            let mut path = kurbo::BezPath::new();
            for (i, p) in shape.first()?.iter().enumerate() {
                if i == 0 {
                    path.move_to((p[0], p[1]));
                } else {
                    path.line_to((p[0], p[1]));
                }
            }
            path.close_path();
            let small = kurbo::Shape::area(&path).abs() < self.stroke * self.stroke * 0.5;
            geom::bounds(&path).filter(|_| small).map(|b| b.center())
        });
        if let Some(at) = crumb.filter(|_| !self.clear.is_empty()) {
            out.push(Warning {
                at,
                says: "The drop leaves a crumb of a line",
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Body, Node};
    use crate::paint::{Ink, Paint, Rgba, Stroke};
    use crate::shape::{Shape, Sub};
    use kurbo::BezPath;
    use std::sync::Arc;

    fn line(id: u32, svg: &str) -> Node {
        Node {
            stroke: Some(Stroke::new(Ink::Own(Rgba::BLACK), 1.75)),
            ..Node::new(
                id,
                "Line",
                Body::Shape(Shape::Path {
                    subs: Sub::all_of(&BezPath::from_svg(svg).unwrap()),
                    winding: Winding::NonZero,
                }),
            )
        }
    }

    fn dot(id: u32, x: f64, y: f64, r: f64, role: Role) -> Node {
        Node {
            fill: Paint::Flat(Ink::Own(Rgba::BLACK)),
            role,
            ..Node::new(
                id,
                "Dot",
                Body::Shape(Shape::Ellipse {
                    center: Point::new(x, y),
                    radii: kurbo::Vec2::new(r, r),
                    start: 0.0,
                    sweep: 360.0,
                    hole: 0.0,
                }),
            )
        }
    }

    fn icon(nodes: Vec<Node>) -> Icon {
        let mut board = Board::new(1, "Icon", 24.0, 24.0);
        board.nodes = nodes.into_iter().map(Arc::new).collect();
        Icon::of(
            &mut Evaluator::new(Arc::default()),
            &board,
            &Family::default(),
        )
    }

    const GRID: Rect = Rect::new(0.0, 0.0, 24.0, 24.0);

    #[test]
    fn a_weight_moves_the_outline_by_what_the_rule_says() {
        let icon = icon(vec![line(1, "M4 12H20")]);
        for (weight, width) in [
            (200.0, 1.085),
            (400.0, 1.75),
            (700.0, 2.7475),
            (900.0, 2.7475),
        ] {
            let bounds = icon.at(weight).ink.bounds().unwrap();
            assert!((bounds.height() - width).abs() < 0.01, "{weight}");
        }
        assert_eq!(icon.warnings(GRID), []);
    }

    #[test]
    fn a_drop_keeps_its_moat_at_every_weight() {
        let icon = icon(vec![
            line(1, "M2 12H22"),
            dot(2, 12.0, 12.0, 2.0, Role::Drop),
        ]);
        for weight in WEIGHTS {
            let drawn = icon.at(weight);
            let left = drawn.ink.shapes()[0][0]
                .iter()
                .map(|p| p[0])
                .filter(|x| *x < 12.0)
                .fold(0.0, f64::max);
            let drop = drawn.drop.bounds().unwrap().x0;
            // The line ends in a hollow, whose corners reach a little nearer.
            assert!(
                (drop - left - 1.45).abs() < 0.3,
                "{weight}: {}",
                drop - left
            );
            assert_eq!(drawn.ink.parts(0.01).0, 2);
        }
    }

    #[test]
    fn a_drop_inside_is_part_of_the_first_line() {
        let icon = icon(vec![
            line(1, "M4 4H20V20H4Z"),
            Node {
                role: Role::Inside,
                ..line(2, "M0 0H24V9H0Z")
            },
        ]);
        let drop = icon.at(400.0).drop.bounds().unwrap();
        assert!((drop.x0 - 3.125).abs() < 0.01 && (drop.y1 - 9.0).abs() < 0.01);
        assert_eq!(icon.at(400.0).whole().parts(0.01), (1, 1));
    }

    #[test]
    fn what_reads_badly_is_told() {
        let past = icon(vec![line(1, "M1 12H23.5")]);
        assert_eq!(past.warnings(GRID)[0].says, "Goes past its square at 700");
        let tight = icon(vec![line(1, "M4 10H20"), line(2, "M4 13.2H20")]);
        let warnings = tight.warnings(GRID);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!((warnings[0].at.y - 11.6).abs() < 0.2);
    }
}
