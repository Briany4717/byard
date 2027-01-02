//! What can be done to the nodes of a board: moving, turning, putting together and
//! taking apart.
//!
//! Each of these is a function of a board and says nothing to anyone. The undo, the
//! poses and what is chosen are [`crate::session`]'s.

use std::collections::BTreeMap;
use std::sync::Arc;

use kurbo::{Affine, BezPath, Point, Rect, Vec2};

use crate::doc::{Board, Body, Document, Id, Joint, Node, find};
use crate::eval::{Evaluator, Piece};
use crate::geom::{self, Region, Winding};
use crate::paint::Stroke;
use crate::shape::{Shape, Sub};

/// The point `node` turns about.
#[must_use]
pub fn pivot(node: &Arc<Node>, evaluator: &mut Evaluator) -> Point {
    node.pivot.unwrap_or_else(|| {
        let frame = evaluator.frame(node, 0.01);
        frame.map_or(Point::ZERO, |(bounds, _)| bounds.center())
    })
}

/// `node` moved `by`. With `lines`, its lines, corners and effects grow with it; else
/// only its form does.
///
/// A shape stays what it is as long as it can: a box that is turned is a box with
/// another turn. One that is skewed becomes a path, since a box cannot be.
#[must_use]
pub fn mapped(node: &Arc<Node>, by: Affine, lines: bool, evaluator: &mut Evaluator) -> Node {
    let at = pivot(node, evaluator);
    let mut out = Node::clone(node);
    let [a, b, c, d, ..] = (by * Affine::rotate(node.turn.to_radians())).as_coeffs();
    let (right, down) = (Vec2::new(a, b), Vec2::new(c, d));
    let (sx, sy) = (right.hypot(), down.hypot() * right.cross(down).signum());
    let size = (sx * sy).abs().sqrt();
    // Its form by its own sides, and what is left of `by` is a turn.
    let square = right.dot(down).abs() <= 1e-9 * (sx * sy).abs().max(1e-12);
    let even = (sx - sy.abs()).abs() < 1e-9 * sx.max(1e-12);
    let can = |shape: &Shape| match shape {
        Shape::Path { .. } | Shape::Rect { .. } => true,
        // A part of an oval is counted from its right, and one that was made wider has
        // its ends elsewhere.
        Shape::Ellipse { sweep, .. } => even || sweep.abs() >= 360.0,
        Shape::Ngon { .. } | Shape::Lobes { .. } | Shape::Tear { .. } | Shape::Text(_) => {
            even && sy > 0.0
        }
    };
    let to = by * at;
    let own = Affine::translate(to.to_vec2())
        * Affine::scale_non_uniform(sx, sy)
        * Affine::translate(-at.to_vec2());
    match &mut out.body {
        Body::Shape(shape) if square && can(shape) => {
            shape.fit_to(
                Rect::from_origin_size(Point::ZERO, (1.0, 1.0)),
                Rect::new(
                    own.as_coeffs()[4],
                    own.as_coeffs()[5],
                    own.as_coeffs()[4] + sx,
                    own.as_coeffs()[5] + sy,
                ),
            );
            if lines || even {
                grow_corners(shape, size, lines);
            }
            out.turn = right.atan2().to_degrees();
            out.pivot = node.pivot.map(|p| by * p);
        }
        Body::Shape(shape) => {
            let way = by * Affine::rotate_about(node.turn.to_radians(), at);
            let path = match &*shape {
                Shape::Text(text) => evaluator.letters().outline(text),
                other => other.path(),
            };
            *shape = Shape::Path {
                winding: shape.winding(),
                subs: Sub::all_of(&(way * path)),
            };
            out.turn = 0.0;
            out.pivot = node.pivot.map(|p| by * p);
        }
        Body::Group { nodes, joint } => {
            let own = if square {
                out.turn = right.atan2().to_degrees();
                own
            } else {
                out.turn = 0.0;
                by * Affine::rotate_about(node.turn.to_radians(), at)
            };
            for child in nodes {
                *child = Arc::new(mapped(child, own, lines, evaluator));
            }
            if let Joint::Melt(radius) = joint {
                *radius *= if lines { size } else { 1.0 };
            }
            out.pivot = node.pivot.map(|p| by * p);
        }
    }
    if out.turn.abs() < 1e-9 {
        out.turn = 0.0;
    }
    if lines {
        if let Some(stroke) = &mut out.stroke {
            stroke.width *= size;
            stroke.offset *= size;
            stroke.dash = stroke.dash.map(|(on, off)| (on * size, off * size));
        }
        out.glow *= size;
    }
    let whole = by.determinant().abs().sqrt();
    for effect in &mut out.effects {
        effect.place(|p| by * p);
        if lines {
            effect.grow(whole);
        }
    }
    out
}

/// Makes the round corners of `shape` as much larger as it got.
fn grow_corners(shape: &mut Shape, by: f64, lines: bool) {
    if !lines {
        return;
    }
    match shape {
        Shape::Rect { radii, .. } => radii.iter_mut().for_each(|r| *r *= by),
        Shape::Path { subs, .. } => subs
            .iter_mut()
            .flat_map(|s| &mut s.knots)
            .for_each(|k| k.round *= by),
        _ => {}
    }
}

/// Those of `ids` that are in none of the others, in the order they are drawn.
#[must_use]
pub fn topmost(board: &Board, ids: &[Id]) -> Vec<Id> {
    fn look(nodes: &[Arc<Node>], ids: &[Id], out: &mut Vec<Id>) {
        for node in nodes {
            if ids.contains(&node.id) {
                out.push(node.id);
            } else {
                look(node.children(), ids, out);
            }
        }
    }
    let mut out = Vec::new();
    look(&board.nodes, ids, &mut out);
    out
}

/// The way from the space `id`'s place is in to the board's: that of the groups it is
/// in.
#[must_use]
pub fn way_to(board: &Board, id: Id, evaluator: &mut Evaluator) -> Affine {
    let tolerance = Evaluator::tolerance(board);
    let mut way = Affine::IDENTITY;
    for above in board.above(id) {
        if let Some(group) = board.node(above) {
            if let Some((_, own)) = evaluator.frame(group, tolerance) {
                way *= own;
            }
        }
    }
    way
}

/// Moves each of `ids` `by`, which is in the board's space.
pub fn map(board: &mut Board, ids: &[Id], by: Affine, lines: bool, evaluator: &mut Evaluator) {
    for id in topmost(board, ids) {
        let way = way_to(board, id, evaluator);
        let Some(node) = board.node(id).cloned() else {
            continue;
        };
        if way.determinant().abs() < 1e-12 {
            continue;
        }
        let own = way.inverse() * by * way;
        let new = mapped(&node, own, lines, evaluator);
        board.change(id, |node| *node = new);
    }
}

/// Moves each of `ids` `by`. Cheaper than [`map`], and keeps every number as it is but
/// the place.
pub fn shift(board: &mut Board, ids: &[Id], by: Vec2, evaluator: &mut Evaluator) {
    for id in topmost(board, ids) {
        let way = way_to(board, id, evaluator);
        if way.determinant().abs() < 1e-12 {
            continue;
        }
        let [a, b, c, d, ..] = way.inverse().as_coeffs();
        let own = Affine::new([a, b, c, d, 0.0, 0.0]) * by.to_point();
        board.change(id, |node| node.shift(own.to_vec2()));
    }
}

/// The box round `ids` as they are seen, but for their lines.
#[must_use]
pub fn bounds(board: &Board, ids: &[Id], evaluator: &mut Evaluator) -> Option<Rect> {
    topmost(board, ids)
        .into_iter()
        .map(|id| node_bounds(board, id, evaluator))
        .fold(None, geom::joined)
}

/// The box round one node as it is seen, but for its line and what its effects add.
#[must_use]
pub fn node_bounds(board: &Board, id: Id, evaluator: &mut Evaluator) -> Option<Rect> {
    let node = board.node(id)?;
    let tolerance = Evaluator::tolerance(board);
    let above = way_to(board, id, evaluator);
    let (flat, way) = evaluator.frame(node, tolerance)?;
    let way = above * way;
    if way == Affine::IDENTITY {
        return Some(flat);
    }
    match node.shape() {
        // The box of a turned box is larger than the one of what is in it.
        Some(shape) if !matches!(shape, Shape::Text(_)) => geom::bounds(&(way * shape.path())),
        _ => Some(way.transform_rect_bbox(flat)),
    }
}

/// Where a side goes when things are lined up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    /// Their left sides.
    Left,
    /// Their middles, from side to side.
    Center,
    /// Their right sides.
    Right,
    /// Their tops.
    Top,
    /// Their middles, from top to bottom.
    Middle,
    /// Their bottoms.
    Bottom,
}

/// Lines `ids` up: to each other, or to the board when there is one.
pub fn align(board: &mut Board, ids: &[Id], edge: Edge, evaluator: &mut Evaluator) {
    let ids = topmost(board, ids);
    let to = if ids.len() == 1 {
        Some(Rect::new(0.0, 0.0, board.width, board.height))
    } else {
        bounds(board, &ids, evaluator)
    };
    let Some(to) = to else { return };
    for id in ids {
        let Some(own) = node_bounds(board, id, evaluator) else {
            continue;
        };
        let by = match edge {
            Edge::Left => Vec2::new(to.x0 - own.x0, 0.0),
            Edge::Center => Vec2::new(to.center().x - own.center().x, 0.0),
            Edge::Right => Vec2::new(to.x1 - own.x1, 0.0),
            Edge::Top => Vec2::new(0.0, to.y0 - own.y0),
            Edge::Middle => Vec2::new(0.0, to.center().y - own.center().y),
            Edge::Bottom => Vec2::new(0.0, to.y1 - own.y1),
        };
        shift(board, &[id], by, evaluator);
    }
}

/// Puts as much between each of `ids` and the next, from side to side or, with
/// `down`, from top to bottom. With a `gap` it is that, and else what makes the first
/// and the last stay.
pub fn distribute(
    board: &mut Board,
    ids: &[Id],
    down: bool,
    gap: Option<f64>,
    evaluator: &mut Evaluator,
) {
    let span = |r: Rect| if down { (r.y0, r.y1) } else { (r.x0, r.x1) };
    let mut all: Vec<(Id, (f64, f64))> = topmost(board, ids)
        .into_iter()
        .filter_map(|id| Some((id, span(node_bounds(board, id, evaluator)?))))
        .collect();
    if all.len() < 2 || (gap.is_none() && all.len() < 3) {
        return;
    }
    all.sort_by(|a, b| (a.1.0 + a.1.1).total_cmp(&(b.1.0 + b.1.1)));
    let first = all[0].1.0;
    let gap = gap.unwrap_or_else(|| {
        let last = all[all.len() - 1].1.1;
        let filled: f64 = all.iter().map(|(_, (a, b))| b - a).sum();
        #[allow(clippy::cast_precision_loss, reason = "a few things")]
        let gaps = (all.len() - 1) as f64;
        (last - first - filled) / gaps
    });
    let mut at = first;
    for (id, (from, to)) in all {
        let by = at - from;
        let by = if down {
            Vec2::new(0.0, by)
        } else {
            Vec2::new(by, 0.0)
        };
        shift(board, &[id], by, evaluator);
        at += to - from + gap;
    }
}

/// Mirrors `ids` in place, from side to side or, with `down`, from top to bottom.
pub fn flip(board: &mut Board, ids: &[Id], down: bool, evaluator: &mut Evaluator) {
    let Some(all) = bounds(board, ids, evaluator) else {
        return;
    };
    let way = if down { (1.0, 0.0) } else { (0.0, 1.0) };
    let by = Affine::reflect(all.center(), way);
    map(board, ids, by, false, evaluator);
}

/// Which way things go in the pile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Order {
    /// Over everything.
    Front,
    /// Over the next.
    Forward,
    /// Under the one before.
    Backward,
    /// Under everything.
    Back,
}

/// Moves `ids` in the pile of the group each is in. What goes together keeps its own
/// order.
pub fn order(board: &mut Board, ids: &[Id], to: Order) {
    let mut ids = topmost(board, ids);
    if matches!(to, Order::Forward | Order::Back) {
        ids.reverse();
    }
    for id in &ids {
        let Some((list, i)) = board.place(*id) else {
            continue;
        };
        let to = match to {
            Order::Front => list.len() - 1,
            Order::Back => 0,
            // It does not go past another that goes with it.
            Order::Forward if i + 1 < list.len() && !ids.contains(&list[i + 1].id) => i + 1,
            Order::Backward if i > 0 && !ids.contains(&list[i - 1].id) => i - 1,
            _ => continue,
        };
        let node = list.remove(i);
        list.insert(to, node);
    }
}

/// Puts `ids` together in a group where the topmost of them is. Gives the group's id.
pub fn group(
    document: &mut Document,
    board: Id,
    ids: &[Id],
    joint: Joint,
    evaluator: &mut Evaluator,
) -> Option<Id> {
    let fresh = document.fresh();
    let board = document.board_mut(board)?;
    let ids = topmost(board, ids);
    let last = *ids.last()?;
    let home = board.above(last).last().copied();
    let into = way_to(board, last, evaluator);
    if into.determinant().abs() < 1e-12 {
        return None;
    }
    let mut taken = Vec::with_capacity(ids.len());
    for id in &ids {
        // One that comes from another group stays where it is seen.
        let from = way_to(board, *id, evaluator);
        let node = board.node(*id).cloned()?;
        let way = into.inverse() * from;
        let same = board.above(*id).last().copied() == home;
        taken.push(if same {
            node
        } else {
            Arc::new(mapped(&node, way, false, evaluator))
        });
    }
    // In the topmost one's place, which is there as long as it is.
    let (list, i) = board.place(last)?;
    let role = list[i].role;
    let name = match joint {
        Joint::None => "Group",
        Joint::Union => "Union",
        Joint::Subtract => "Subtract",
        Joint::Intersect => "Intersect",
        Joint::Exclude => "Exclude",
        Joint::Melt(_) => "Melt",
        Joint::Blend(_) => "Blend",
        Joint::Mask => "Mask",
    };
    let group = Node {
        role,
        ..Node::new(
            fresh,
            name,
            Body::Group {
                nodes: taken,
                joint,
            },
        )
    };
    list.insert(i + 1, Arc::new(group));
    for id in &ids {
        // Those in the group have the same ids, and the ones outside go: the first
        // that is found is never the one inside of the new group, which is after it.
        remove_outside(&mut board.nodes, *id, fresh);
    }
    drop_empty(&mut board.nodes, fresh);
    Some(fresh)
}

fn remove_outside(nodes: &mut Vec<Arc<Node>>, id: Id, but: Id) -> bool {
    if let Some(i) = nodes.iter().position(|n| n.id == id) {
        nodes.remove(i);
        return true;
    }
    for node in nodes {
        if node.id != but && find(node.children(), id).is_some() {
            if let Body::Group { nodes, .. } = &mut Arc::make_mut(node).body {
                if remove_outside(nodes, id, but) {
                    return true;
                }
            }
        }
    }
    false
}

/// Drops the groups that hold nothing, but for `keep`.
fn drop_empty(nodes: &mut Vec<Arc<Node>>, keep: Id) {
    let hollow = |n: &Node| matches!(&n.body, Body::Group { nodes, .. } if nodes.is_empty());
    let inner = |n: &Node| {
        let mut any = false;
        for child in n.children() {
            child.walk(&mut |c| any |= hollow(c));
        }
        any
    };
    for node in nodes.iter_mut() {
        if inner(node) {
            if let Body::Group { nodes, .. } = &mut Arc::make_mut(node).body {
                drop_empty(nodes, keep);
            }
        }
    }
    nodes.retain(|n| n.id == keep || !hollow(n));
}

/// Takes the groups among `ids` apart, each thing where it was seen. Gives what they
/// held.
pub fn ungroup(board: &mut Board, ids: &[Id], evaluator: &mut Evaluator) -> Vec<Id> {
    let tolerance = Evaluator::tolerance(board);
    let mut out = Vec::new();
    for id in topmost(board, ids) {
        let Some(group) = board.node(id).cloned() else {
            continue;
        };
        if group.shape().is_some() {
            out.push(id);
            continue;
        }
        let way = evaluator.frame(&group, tolerance).map(|(_, way)| way);
        let way = way.unwrap_or_default();
        let nodes: Vec<Arc<Node>> = group
            .children()
            .iter()
            .map(|child| {
                let mut child = if way == Affine::IDENTITY {
                    Node::clone(child)
                } else {
                    mapped(child, way, true, evaluator)
                };
                child.opacity *= group.opacity;
                if child.role == crate::doc::Role::Line {
                    child.role = group.role;
                }
                out.push(child.id);
                Arc::new(child)
            })
            .collect();
        if let Some((list, i)) = board.place(id) {
            list.splice(i..=i, nodes);
        }
    }
    out
}

/// Takes `ids` off the board.
pub fn remove(board: &mut Board, ids: &[Id]) {
    for id in topmost(board, ids) {
        board.take(id);
    }
    drop_empty(&mut board.nodes, 0);
    forget(board);
}

/// Drops what the poses have of nodes that are gone.
pub fn forget(board: &mut Board) {
    if board.motion.poses.is_empty() {
        return;
    }
    let mut there = std::collections::HashSet::new();
    board.walk(|n| {
        there.insert(n.id);
    });
    for pose in &mut board.motion.poses {
        pose.nodes.retain(|id, _| there.contains(id));
    }
}

/// Puts copies of `ids` over them, moved `by`, with what the poses have of them.
/// Gives the copies' ids.
pub fn duplicate(
    document: &mut Document,
    board: Id,
    ids: &[Id],
    by: Vec2,
    evaluator: &mut Evaluator,
) -> Vec<Id> {
    let Some(from) = document.board(board).cloned() else {
        return Vec::new();
    };
    let mut was = BTreeMap::new();
    let mut out = Vec::new();
    for id in topmost(&from, ids) {
        let Some(mut copy) = from.node(id).cloned() else {
            continue;
        };
        document.renumber(&mut copy, &mut was);
        out.push(copy.id);
        if let Some((list, i)) = document.board_mut(board).and_then(|b| b.place(id)) {
            list.insert(i + 1, copy);
        }
    }
    if let Some(board) = document.board_mut(board) {
        for pose in &mut board.motion.poses {
            let more: Vec<_> = was
                .iter()
                .filter_map(|(old, new)| {
                    let mut node = Node::clone(pose.nodes.get(old)?);
                    node.id = *new;
                    node.shift(by);
                    Some((*new, Arc::new(node)))
                })
                .collect();
            pose.nodes.extend(more);
        }
        shift(board, &out, by, evaluator);
    }
    out
}

/// Makes each of `ids` the path it is drawn as, with its turn, its effects and its
/// joint done. One of several paints becomes a group of paths.
pub fn flatten(document: &mut Document, board: Id, ids: &[Id], evaluator: &mut Evaluator) {
    let Some(from) = document.board(board).cloned() else {
        return;
    };
    let tolerance = Evaluator::tolerance(&from);
    for id in topmost(&from, ids) {
        let Some(node) = from.node(id) else { continue };
        let pieces = evaluator.node(node, tolerance);
        let mut made: Vec<Node> = Vec::new();
        for piece in pieces.iter() {
            // Pieces painted alike are one path.
            let alike = made.last_mut().filter(|last| {
                last.fill == piece.fill
                    && last.stroke == piece.stroke
                    && (last.opacity - piece.opacity).abs() < 1e-9
                    && !matches!(piece.fill, crate::paint::Paint::Gradient(_))
            });
            let subs = Sub::all_of(&clipped(piece, tolerance));
            if let Some(Body::Shape(Shape::Path { subs: own, .. })) =
                alike.map(|node| &mut node.body)
            {
                own.extend(subs);
                continue;
            }
            made.push(Node {
                fill: piece.fill.duplicate(),
                stroke: piece.stroke.as_ref().map(Stroke::duplicate),
                opacity: piece.opacity,
                glow: piece.glow,
                role: node.role,
                delay: node.delay,
                ..Node::new(
                    id,
                    crate::paint::copy_text(&node.name),
                    Body::Shape(Shape::Path {
                        subs,
                        winding: piece.winding,
                    }),
                )
            });
        }
        let new = match made.len() {
            0 => continue,
            1 => made.remove(0),
            _ => {
                for part in &mut made {
                    part.id = document.fresh();
                }
                Node {
                    role: node.role,
                    ..Node::new(
                        id,
                        crate::paint::copy_text(&node.name),
                        Body::Group {
                            nodes: made.into_iter().map(Arc::new).collect(),
                            joint: Joint::None,
                        },
                    )
                }
            }
        };
        if let Some(board) = document.board_mut(board) {
            board.change(id, |node| *node = new);
            for pose in &mut board.motion.poses {
                pose.nodes.remove(&id);
            }
            forget(board);
        }
    }
}

fn clipped(piece: &Piece, tolerance: f64) -> BezPath {
    match &piece.clip {
        Some(clip) => Region::of(&piece.path, piece.winding, tolerance)
            .within(&Region::of(clip, Winding::NonZero, tolerance))
            .path(),
        None => crate::eval::copy_path(&piece.path),
    }
}

/// Makes the lines of `ids` shapes, filled with what they were drawn with.
pub fn outline(document: &mut Document, board: Id, ids: &[Id], evaluator: &mut Evaluator) {
    let Some(from) = document.board(board).cloned() else {
        return;
    };
    let tolerance = Evaluator::tolerance(&from);
    for id in topmost(&from, ids) {
        let Some(node) = from.node(id) else { continue };
        if node.shape().is_none() || node.stroke.is_none() {
            continue;
        }
        let pieces = evaluator.node(node, tolerance);
        let Some(stroke) = &node.stroke else { continue };
        let region = pieces
            .iter()
            .filter_map(|p| p.stroke.as_ref().map(|s| p.line_region(s, tolerance)))
            .fold(Region::empty(tolerance), |all, one| all.with(&one));
        let line = Node {
            fill: stroke.paint.duplicate(),
            stroke: None,
            role: node.role,
            opacity: node.opacity,
            glow: node.glow,
            ..Node::new(
                id,
                crate::paint::copy_text(&node.name),
                Body::Shape(Shape::Path {
                    subs: Sub::all_of(&region.path()),
                    winding: Winding::NonZero,
                }),
            )
        };
        let new = if node.fill.is_some() {
            // What it was filled with stays under the line.
            let mut body = Node::clone(node);
            body.id = document.fresh();
            body.stroke = None;
            let mut line = line;
            line.id = document.fresh();
            line.name = String::from("Line");
            Node {
                role: node.role,
                ..Node::new(
                    id,
                    crate::paint::copy_text(&node.name),
                    Body::Group {
                        nodes: vec![Arc::new(body), Arc::new(line)],
                        joint: Joint::None,
                    },
                )
            }
        } else {
            line
        };
        if let Some(board) = document.board_mut(board) {
            board.change(id, |node| *node = new);
            for pose in &mut board.motion.poses {
                pose.nodes.remove(&id);
            }
        }
    }
}

/// Makes the shapes among `ids` paths, with knots to move, and nothing else of them
/// different.
pub fn to_path(board: &mut Board, ids: &[Id], evaluator: &Evaluator) {
    for id in ids {
        board.change(*id, |node| {
            if let Body::Shape(shape) = &mut node.body {
                if !matches!(shape, Shape::Path { .. }) {
                    let path = match &*shape {
                        Shape::Text(text) => evaluator.letters().outline(text),
                        other => other.path(),
                    };
                    *shape = Shape::Path {
                        winding: shape.winding(),
                        subs: Sub::all_of(&path),
                    };
                }
            }
        });
    }
}

/// Draws the paths among `ids` again with as few knots as keep them within `slack` of
/// what they are.
pub fn simplify(board: &mut Board, ids: &[Id], slack: f64) {
    for id in ids {
        board.change(*id, |node| {
            if let Body::Shape(Shape::Path { subs, .. }) = &mut node.body {
                let mut out = BezPath::new();
                for sub in subs.iter() {
                    let mut path = BezPath::new();
                    sub.draw(&mut path);
                    for line in geom::flatten(&path, slack / 8.0) {
                        if line.closed {
                            geom::fit_closed(&line.points, slack, &mut out);
                        } else {
                            out.extend(geom::fit_open(&line.points, slack));
                        }
                    }
                }
                let new = Sub::all_of(&out);
                let count = |s: &[Sub]| s.iter().map(|s| s.knots.len()).sum::<usize>();
                if count(&new) < count(subs) {
                    *subs = new;
                }
            }
        });
    }
}

/// Joins the open lines of `ids` where their ends are nearest, as one path with the
/// paint of the first. One line alone is closed.
pub fn join(board: &mut Board, ids: &[Id], evaluator: &mut Evaluator) -> Option<Id> {
    let ids = topmost(board, ids);
    let first = *ids.first()?;
    let mut lines: Vec<Sub> = Vec::new();
    for id in &ids {
        let node = Arc::clone(board.node(*id)?);
        // Turns are done first, so all are in one space.
        let flat = Arc::new(mapped(
            &node,
            way_to(board, *id, evaluator),
            false,
            evaluator,
        ));
        let shape = flat.shape()?;
        let way = Affine::rotate_about(flat.turn.to_radians(), pivot(&flat, evaluator));
        let mut path = BezPath::new();
        match shape {
            Shape::Path { subs, .. } => {
                for sub in subs {
                    sub.draw(&mut path);
                }
            }
            other => {
                for sub in Sub::all_of(&other.path()) {
                    sub.draw(&mut path);
                }
            }
        }
        lines.extend(Sub::all_of(&(way * path)));
    }
    let (mut open, closed): (Vec<Sub>, Vec<Sub>) = lines.into_iter().partition(|s| !s.closed);
    if open.is_empty() {
        return None;
    }
    let mut line = open.remove(0);
    if open.is_empty() {
        line.close();
        // Its ends are not at one place, so a straight side joins them.
        line.closed = true;
    }
    while !open.is_empty() {
        let (start, end) = (line.knots.first()?.at, line.knots.last()?.at);
        // Which line comes next, whether it is turned round, and whether this one is.
        let mut best: Option<(f64, usize, bool, bool)> = None;
        for (i, other) in open.iter().enumerate() {
            let (a, b) = (other.knots.first()?.at, other.knots.last()?.at);
            for (far, turned, own) in [
                (end.distance(a), false, false),
                (end.distance(b), true, false),
                (start.distance(a), false, true),
                (start.distance(b), true, true),
            ] {
                if best.is_none_or(|(least, ..)| far < least) {
                    best = Some((far, i, turned, own));
                }
            }
        }
        let (far, i, turned, own) = best?;
        let mut next = open.remove(i);
        if turned {
            next.reverse();
        }
        if own {
            line.reverse();
        }
        if far < 1e-6 {
            let joined = next.knots.remove(0);
            line.knots.last_mut()?.after = joined.after;
        }
        line.knots.append(&mut next.knots);
    }
    let way = way_to(board, first, evaluator);
    let mut subs = vec![line];
    subs.extend(closed);
    let back = way.inverse();
    for knot in subs.iter_mut().flat_map(|s| &mut s.knots) {
        *knot = knot.mapped(back);
    }
    board.change(first, |node| {
        node.turn = 0.0;
        node.scale = 1.0;
        node.pivot = None;
        node.body = Body::Shape(Shape::Path {
            subs,
            winding: Winding::NonZero,
        });
    });
    for id in &ids[1..] {
        board.take(*id);
    }
    forget(board);
    Some(first)
}

/// Makes each line of the paths among `ids` a node of its own. Gives all of them.
pub fn split(document: &mut Document, board: Id, ids: &[Id]) -> Vec<Id> {
    let Some(from) = document.board(board).cloned() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for id in topmost(&from, ids) {
        out.push(id);
        let Some(node) = from.node(id) else { continue };
        let Some(Shape::Path { subs, winding }) = node.shape() else {
            continue;
        };
        if subs.len() < 2 {
            continue;
        }
        let nodes: Vec<Arc<Node>> = subs
            .iter()
            .enumerate()
            .map(|(i, sub)| {
                let mut one = Node::clone(node);
                if i > 0 {
                    one.id = document.fresh();
                    out.push(one.id);
                }
                one.body = Body::Shape(Shape::Path {
                    subs: vec![Sub {
                        knots: Vec::from(sub.knots.as_slice()),
                        closed: sub.closed,
                    }],
                    winding: *winding,
                });
                Arc::new(one)
            })
            .collect();
        if let Some((list, i)) = document.board_mut(board).and_then(|b| b.place(id)) {
            list.splice(i..=i, nodes);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::{Effect, Kind};
    use crate::paint::{Ink, Paint, Rgba, Stroke};

    fn evaluator() -> Evaluator {
        Evaluator::new(Arc::default())
    }

    fn boxed(id: Id, x: f64, y: f64, w: f64, h: f64) -> Arc<Node> {
        Arc::new(Node {
            fill: Paint::Flat(Ink::Own(Rgba::BLACK)),
            ..Node::new(
                id,
                format!("Box {id}"),
                Body::Shape(Shape::Rect {
                    rect: Rect::new(x, y, x + w, y + h),
                    radii: [0.0; 4],
                    smooth: 0.0,
                }),
            )
        })
    }

    fn document(nodes: Vec<Arc<Node>>) -> (Document, Id) {
        let mut document = Document {
            next: 100,
            ..Document::default()
        };
        let id = document.fresh();
        let mut board = Board::new(id, "A", 200.0, 200.0);
        board.nodes = nodes;
        document.boards.push(Arc::new(board));
        (document, id)
    }

    fn seen(board: &Board, id: Id) -> Rect {
        node_bounds(board, id, &mut evaluator()).unwrap()
    }

    fn near(a: Rect, b: (f64, f64, f64, f64)) {
        let far = [a.x0 - b.0, a.y0 - b.1, a.x1 - b.2, a.y1 - b.3];
        assert!(far.iter().all(|d| d.abs() < 1e-6), "{a:?} {b:?}");
    }

    #[test]
    fn a_box_stays_a_box_when_it_is_turned_and_mirrored() {
        let mut ev = evaluator();
        let node = boxed(1, 10.0, 10.0, 40.0, 20.0);
        let turned = mapped(
            &node,
            Affine::rotate_about(0.5, Point::new(0.0, 0.0)),
            false,
            &mut ev,
        );
        assert!((turned.turn - 0.5_f64.to_degrees()).abs() < 1e-9);
        assert_eq!(turned.shape().unwrap().kind(), "rect");
        let back = mapped(&Arc::new(turned), Affine::rotate(-0.5), false, &mut ev);
        near(
            back.shape().unwrap().path_bounds(),
            (10.0, 10.0, 50.0, 30.0),
        );
        let skewed = mapped(&node, Affine::skew(0.5, 0.0), false, &mut ev);
        assert_eq!(skewed.shape().unwrap().kind(), "path");
        // Wider while it is turned a quarter is higher for the box itself.
        let mut quarter = Node::clone(&node);
        quarter.turn = 90.0;
        let wide = mapped(
            &Arc::new(quarter),
            Affine::scale_non_uniform(2.0, 1.0),
            false,
            &mut ev,
        );
        assert_eq!(wide.shape().unwrap().kind(), "rect");
        let size = wide.shape().unwrap().path_bounds().size();
        assert!((size.width - 40.0).abs() < 1e-6 && (size.height - 40.0).abs() < 1e-6);
    }

    #[test]
    fn things_are_lined_up_and_spread() {
        let (mut document, id) = document(vec![
            boxed(1, 0.0, 0.0, 10.0, 10.0),
            boxed(2, 50.0, 20.0, 20.0, 10.0),
            boxed(3, 90.0, 5.0, 10.0, 40.0),
        ]);
        let mut ev = evaluator();
        let board = document.board_mut(id).unwrap();
        align(board, &[1, 2, 3], Edge::Middle, &mut ev);
        assert!((seen(board, 1).center().y - 22.5).abs() < 1e-9);
        distribute(board, &[1, 2, 3], false, None, &mut ev);
        near(seen(board, 2), (40.0, 17.5, 60.0, 27.5));
        distribute(board, &[1, 2, 3], false, Some(4.0), &mut ev);
        assert!((seen(board, 3).x0 - 38.0).abs() < 1e-9);
        align(board, &[1], Edge::Center, &mut ev);
        assert!((seen(board, 1).center().x - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_group_is_made_and_taken_apart_with_nothing_moved() {
        let (mut document, id) = document(vec![
            boxed(1, 0.0, 0.0, 10.0, 10.0),
            boxed(2, 50.0, 20.0, 20.0, 10.0),
            boxed(3, 90.0, 5.0, 10.0, 40.0),
        ]);
        let mut ev = evaluator();
        let made = group(&mut document, id, &[1, 2], Joint::None, &mut ev).unwrap();
        let board = document.board_mut(id).unwrap();
        assert_eq!(
            board.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
            [made, 3]
        );
        board.change(made, |g| g.turn = 30.0);
        let was = (seen(board, 1), seen(board, 2));
        assert_eq!(ungroup(board, &[made], &mut ev), [1, 2]);
        let now = (seen(board, 1), seen(board, 2));
        near(now.0, (was.0.x0, was.0.y0, was.0.x1, was.0.y1));
        near(now.1, (was.1.x0, was.1.y0, was.1.x1, was.1.y1));
    }

    #[test]
    fn what_is_in_a_turned_group_moves_as_the_hand_does() {
        let (mut document, id) = document(vec![
            boxed(1, 0.0, 0.0, 10.0, 10.0),
            boxed(2, 50.0, 0.0, 10.0, 10.0),
        ]);
        let mut ev = evaluator();
        let made = group(&mut document, id, &[1, 2], Joint::None, &mut ev).unwrap();
        let board = document.board_mut(id).unwrap();
        board.change(made, |g| {
            g.turn = 90.0;
            g.pivot = Some(Point::ZERO);
        });
        let was = seen(board, 1);
        shift(board, &[1], Vec2::new(7.0, 0.0), &mut ev);
        let now = seen(board, 1);
        assert!((now.x0 - was.x0 - 7.0).abs() < 1e-9 && (now.y0 - was.y0).abs() < 1e-9);
    }

    #[test]
    fn the_pile_is_put_in_order() {
        let boxes = (1..=4).map(|i| boxed(i, 0.0, 0.0, 1.0, 1.0)).collect();
        let (mut document, id) = document(boxes);
        let board = document.board_mut(id).unwrap();
        let ids = |b: &Board| b.nodes.iter().map(|n| n.id).collect::<Vec<_>>();
        order(board, &[1, 2], Order::Forward);
        assert_eq!(ids(board), [3, 1, 2, 4]);
        order(board, &[1, 2], Order::Front);
        assert_eq!(ids(board), [3, 4, 1, 2]);
        order(board, &[1, 2], Order::Front);
        assert_eq!(ids(board), [3, 4, 1, 2]);
        order(board, &[4, 2], Order::Back);
        assert_eq!(ids(board), [4, 2, 3, 1]);
        order(board, &[2, 3], Order::Backward);
        assert_eq!(ids(board), [2, 3, 4, 1]);
    }

    #[test]
    fn copies_have_ids_of_their_own_and_their_poses() {
        let (mut document, id) = document(vec![boxed(1, 0.0, 0.0, 10.0, 10.0)]);
        document
            .board_mut(id)
            .unwrap()
            .motion
            .poses
            .push(crate::motion::Pose {
                id: 50,
                name: "Far".into(),
                nodes: BTreeMap::from([(1, boxed(1, 20.0, 0.0, 10.0, 10.0))]),
            });
        let made = duplicate(
            &mut document,
            id,
            &[1],
            Vec2::new(5.0, 0.0),
            &mut evaluator(),
        );
        let board = document.board_mut(id).unwrap();
        assert_eq!(made.len(), 1);
        near(seen(board, made[0]), (5.0, 0.0, 15.0, 10.0));
        let posed = crate::motion::posed(board, 50).into_owned();
        near(seen(&posed, made[0]), (25.0, 0.0, 35.0, 10.0));
        remove(board, &made);
        assert_eq!(board.motion.poses[0].nodes.len(), 1);
    }

    #[test]
    fn effects_become_paths_and_lines_become_shapes() {
        let mut node = Node::clone(&boxed(1, 0.0, 0.0, 10.0, 10.0));
        let mut trail = Effect::new(Kind::Trail, Point::ZERO);
        trail.set("count", 3.0);
        trail.set("dx", 20.0);
        trail.set("scale", 100.0);
        trail.set("fade", 100.0);
        node.effects.push(trail);
        node.stroke = Some(Stroke::new(Ink::Own(Rgba::WHITE), 2.0));
        let (mut document, id) = document(vec![Arc::new(node)]);
        let mut ev = evaluator();
        flatten(&mut document, id, &[1], &mut ev);
        let board = document.board(id).unwrap();
        let Some(Shape::Path { subs, .. }) = board.nodes[0].shape() else {
            panic!("a path");
        };
        assert!(subs.len() >= 3 && board.nodes[0].effects.is_empty());
        outline(&mut document, id, &[1], &mut ev);
        let node = &document.board(id).unwrap().nodes[0];
        assert_eq!(node.children().len(), 2);
        assert!(node.children()[1].stroke.is_none());
    }

    #[test]
    fn lines_are_joined_end_to_end_and_split_again() {
        let line = |id, svg: &str| {
            Arc::new(Node {
                stroke: Some(Stroke::new(Ink::Own(Rgba::BLACK), 2.0)),
                ..Node::new(
                    id,
                    "Line",
                    Body::Shape(Shape::Path {
                        subs: Sub::all_of(&BezPath::from_svg(svg).unwrap()),
                        winding: Winding::NonZero,
                    }),
                )
            })
        };
        let (mut document, id) = document(vec![
            line(1, "M0 0H10"),
            line(2, "M30 10L10 0"),
            line(3, "M0 0V20M50 50H60"),
        ]);
        let board = document.board_mut(id).unwrap();
        assert_eq!(join(board, &[1, 2], &mut evaluator()), Some(1));
        let Some(Shape::Path { subs, .. }) = board.nodes[0].shape() else {
            panic!("a path");
        };
        assert_eq!((subs.len(), subs[0].knots.len()), (1, 3));
        assert_eq!(board.nodes.len(), 2);
        assert_eq!(split(&mut document, id, &[3]).len(), 2);
    }
}

/// Where something goes beside another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Beside {
    /// Over it.
    Over,
    /// Under it.
    Under,
    /// In it, over the rest of what it holds.
    Inside,
}

/// Puts `ids` beside node `to`, in the group it is in or in it. They stay where they
/// are seen and in their own order. One that is `to`, or that `to` is in, stays.
pub fn put(board: &mut Board, ids: &[Id], to: Id, at: Beside, evaluator: &mut Evaluator) {
    let above = board.above(to);
    let mut ids = topmost(board, ids);
    ids.retain(|id| *id != to && !above.contains(id));
    let Some(home) = board.node(to).cloned() else {
        return;
    };
    let at = if at == Beside::Inside && home.shape().is_some() {
        Beside::Over
    } else {
        at
    };
    let mut into = way_to(board, to, evaluator);
    if at == Beside::Inside {
        let own = evaluator.frame(&home, Evaluator::tolerance(board));
        into *= own.map(|(_, way)| way).unwrap_or_default();
    }
    if into.determinant().abs() < 1e-12 {
        return;
    }
    let mut moved = Vec::new();
    for id in ids {
        let by = into.inverse() * way_to(board, id, evaluator);
        let Some(node) = board.take(id) else { continue };
        moved.push(if by == Affine::IDENTITY {
            node
        } else {
            Arc::new(mapped(&node, by, true, evaluator))
        });
    }
    if at == Beside::Inside {
        board.change(to, |group| {
            if let Body::Group { nodes, .. } = &mut group.body {
                nodes.append(&mut moved);
            }
        });
    } else if let Some((list, i)) = board.place(to) {
        let i = if at == Beside::Over { i + 1 } else { i };
        list.splice(i..i, moved);
    }
}
