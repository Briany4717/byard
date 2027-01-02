//! A document while it is worked on: what is chosen, which pose is in front, and every
//! step back and forth.
//!
//! A step is the document as it was, whole. Documents share what did not change
//! ([`crate::doc`]), so a thousand steps are a thousand small differences.
//!
//! A drag is one edit that is done again from where it started each time the hand
//! moves ([`Session::preview`]), so it never adds up errors and can be let go of.

use std::collections::BTreeMap;
use std::sync::Arc;

use kurbo::{Affine, Point, Rect};

use crate::doc::{Board, Body, Document, Id, Node, Role};
use crate::eval::Evaluator;
use crate::geom;
use crate::motion::{self, REST};
use crate::ops;

/// Which knot: its node's line, and its place in it.
pub type KnotAt = (usize, usize);

/// What is in front and what is chosen on it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    /// The board in front, or 0.
    pub board: Id,
    /// The pose in front.
    pub pose: Id,
    /// The nodes that are chosen, in the order they were.
    pub chosen: Vec<Id>,
    /// The group that was opened, whose nodes a press chooses, or 0.
    pub inside: Id,
    /// The path whose knots are in hand, or 0.
    pub bent: Id,
    /// Its knots that are chosen.
    pub knots: Vec<KnotAt>,
}

impl View {
    /// A copy of this view state.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            board: self.board,
            pose: self.pose,
            chosen: Vec::from(self.chosen.as_slice()),
            inside: self.inside,
            bent: self.bent,
            knots: Vec::from(self.knots.as_slice()),
        }
    }

    /// Chooses `ids` and nothing else.
    pub fn choose(&mut self, ids: Vec<Id>) {
        self.chosen = ids;
        self.bent = 0;
        self.knots.clear();
    }
}

struct Step {
    document: Arc<Document>,
    view: View,
    says: String,
    /// What it was made with, so the next with the same goes on with it.
    key: String,
}

/// The most steps kept.
const MOST: usize = 1000;

/// A document that is open.
pub struct Session {
    document: Arc<Document>,
    /// What is in front and chosen.
    pub view: View,
    past: Vec<Step>,
    future: Vec<Step>,
    saved: Arc<Document>,
    /// The document before the drag that goes on, with what is chosen then.
    held: Option<(Arc<Document>, View)>,
    evaluator: Evaluator,
    /// Counts up with every change, for whoever draws to know.
    version: u64,
}

impl Session {
    /// One of `document`, with its first board in front.
    #[must_use]
    pub fn new(document: Document, evaluator: Evaluator) -> Self {
        let document = Arc::new(document);
        let board = document.boards.first().map_or(0, |b| b.id);
        Self {
            saved: Arc::clone(&document),
            document,
            view: View {
                board,
                ..View::default()
            },
            past: Vec::new(),
            future: Vec::new(),
            held: None,
            evaluator,
            version: 1,
        }
    }

    /// The document as it is now.
    #[must_use]
    pub const fn document(&self) -> &Arc<Document> {
        &self.document
    }

    /// The board in front as it rests.
    #[must_use]
    pub fn board(&self) -> Option<&Arc<Board>> {
        self.document.board(self.view.board)
    }

    /// The board in front as its pose has it.
    #[must_use]
    pub fn seen(&self) -> Option<Board> {
        let board = self.board()?;
        Some(motion::posed(board, self.view.pose).into_owned())
    }

    /// What draws it.
    pub const fn evaluator(&mut self) -> &mut Evaluator {
        &mut self.evaluator
    }

    /// How many changes there were.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Whether it has something that was not saved.
    #[must_use]
    pub fn is_changed(&self) -> bool {
        !same_document(&self.document, &self.saved)
    }

    /// Says that what it is now is what the file has.
    pub fn saved(&mut self) {
        self.saved = Arc::clone(&self.document);
    }

    /// Replaces the whole document as one undoable step called `says`, then marks it
    /// as what the file has. Undoing restores the previous document and its view.
    pub fn reload(&mut self, document: Document, says: &str) -> bool {
        self.drop_hold();
        if same_document(&self.document, &document) {
            self.saved = Arc::clone(&self.document);
            return false;
        }
        let (from, was) = (Arc::clone(&self.document), self.view.duplicate());
        let mut view = was.duplicate();
        tidy(&document, &mut view);
        if view.board == 0 {
            view.board = document.boards.first().map_or(0, |b| b.id);
        }
        view.pose = REST;
        let document = Arc::new(document);
        self.document = Arc::clone(&document);
        self.saved = document;
        self.view = view;
        self.push(from, was, says, "");
        true
    }

    /// Says that no file has what it is now, as after it was brought back from a draft.
    pub fn unsaved(&mut self) {
        self.saved = Arc::new(Document {
            name: String::new(),
            boards: Vec::new(),
            ..Document::clone(&self.document)
        });
    }

    /// What going back would undo.
    #[must_use]
    pub fn can_undo(&self) -> Option<&str> {
        self.past.last().map(|s| s.says.as_str())
    }

    /// What going forward would do again.
    #[must_use]
    pub fn can_redo(&self) -> Option<&str> {
        self.future.last().map(|s| s.says.as_str())
    }

    /// Changes the document with `change`, as one step called `says`. Steps with the
    /// same `key`, one after the other, are one. Says whether anything changed.
    pub fn edit(
        &mut self,
        says: &str,
        key: &str,
        change: impl FnOnce(&mut Document, &mut View, &mut Evaluator),
    ) -> bool {
        self.drop_hold();
        let (from, was) = (Arc::clone(&self.document), self.view.duplicate());
        let Some((document, view)) = self.changed(&from, &was, change) else {
            return false;
        };
        self.document = document;
        self.view = view;
        self.push(from, was, says, key);
        true
    }

    /// Changes the document with `change`, from where it was when the drag started and
    /// not from where the last one left it. [`Session::commit`] makes it a step.
    pub fn preview(&mut self, change: impl FnOnce(&mut Document, &mut View, &mut Evaluator)) {
        let (from, was) = if let Some((from, was)) = self.held.as_ref() {
            (Arc::clone(from), was.duplicate())
        } else {
            let held = (Arc::clone(&self.document), self.view.duplicate());
            self.held = Some((Arc::clone(&held.0), held.1.duplicate()));
            held
        };
        let (document, view) = match self.changed(&from, &was, change) {
            Some(new) => new,
            None => (from, was),
        };
        self.document = document;
        self.view = view;
        self.version += 1;
    }

    /// Whether a drag is changing the document.
    #[must_use]
    pub const fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// Makes what the drag did a step called `says`.
    pub fn commit(&mut self, says: &str) {
        if let Some((from, was)) = self.held.take() {
            if !same_document(&from, &self.document) {
                self.push(from, was, says, "");
            }
        }
    }

    /// Lets go of the drag, with nothing changed.
    pub fn cancel(&mut self) {
        if let Some((from, was)) = self.held.take() {
            self.document = from;
            self.view = was;
            self.version += 1;
        }
    }

    fn drop_hold(&mut self) {
        if self.held.is_some() {
            self.commit("Change");
        }
    }

    fn push(&mut self, document: Arc<Document>, view: View, says: &str, key: &str) {
        self.version += 1;
        self.future.clear();
        let goes_on = !key.is_empty() && self.past.last().is_some_and(|s| s.key == key);
        if goes_on {
            return;
        }
        if self.past.len() >= MOST {
            self.past.remove(0);
        }
        self.past.push(Step {
            document,
            view,
            says: says.to_string(),
            key: key.to_string(),
        });
    }

    /// Ends a run of steps with one key: the next starts another.
    pub fn settle(&mut self) {
        if let Some(step) = self.past.last_mut() {
            step.key.clear();
        }
    }

    fn changed(
        &mut self,
        from: &Arc<Document>,
        was: &View,
        change: impl FnOnce(&mut Document, &mut View, &mut Evaluator),
    ) -> Option<(Arc<Document>, View)> {
        let mut document = Document::clone(from);
        let mut view = was.duplicate();
        let rest = document.board(view.board).cloned();
        let pose = rest
            .as_ref()
            .filter(|b| b.motion.pose(view.pose).is_some())
            .map_or(REST, |_| view.pose);
        // What is changed is the pose in front, seen as a board of its own.
        if let (Some(rest), true) = (&rest, pose != REST) {
            if let Some(board) = document.board_mut(view.board) {
                *board = motion::posed(rest, pose).into_owned();
            }
        }
        change(&mut document, &mut view, &mut self.evaluator);
        if let (Some(rest), true) = (&rest, pose != REST) {
            if let Some(board) = document.board_mut(rest.id) {
                absorb(rest, board, pose);
            }
        }
        tidy(&document, &mut view);
        if same_document(from, &document) {
            if view != *was {
                self.view = view;
                self.version += 1;
            }
            return None;
        }
        Some((Arc::new(document), view))
    }

    /// Goes a step back. Says whether there was one.
    pub fn undo(&mut self) -> bool {
        if self.held.is_some() {
            self.cancel();
            return true;
        }
        let Some(step) = self.past.pop() else {
            return false;
        };
        let now = std::mem::replace(&mut self.document, step.document);
        let view = std::mem::replace(&mut self.view, step.view);
        self.future.push(Step {
            document: now,
            view,
            says: step.says,
            key: String::new(),
        });
        self.version += 1;
        true
    }

    /// Does again what was last undone. Says whether there was something.
    pub fn redo(&mut self) -> bool {
        let Some(step) = self.future.pop() else {
            return false;
        };
        let now = std::mem::replace(&mut self.document, step.document);
        let view = std::mem::replace(&mut self.view, step.view);
        self.past.push(Step {
            document: now,
            view,
            says: step.says,
            key: String::new(),
        });
        self.version += 1;
        true
    }

    /// Changes what is in front or chosen, which is no step.
    pub fn look(&mut self, change: impl FnOnce(&mut View, &Document)) {
        let was = self.view.duplicate();
        let document = Arc::clone(&self.document);
        change(&mut self.view, &document);
        tidy(&document, &mut self.view);
        if self.view != was {
            self.version += 1;
        }
    }

    /// The node under `at`: one of the board's, or of the group that is open. With
    /// `deep` it is the shape itself, in however many groups.
    pub fn pick(&mut self, at: Point, slack: f64, deep: bool) -> Option<Id> {
        let board = self.seen()?;
        let tolerance = Evaluator::tolerance(&board);
        let open = board.node(self.view.inside).cloned();
        let evaluator = &mut self.evaluator;
        if let Some(group) = open.filter(|_| !deep) {
            let way = ops::way_to(&board, group.id, evaluator);
            let own = evaluator.frame(&group, tolerance).map(|(_, w)| w);
            let way = way * own.unwrap_or_default();
            if way.determinant().abs() > 1e-12 {
                let local = way.inverse() * at;
                let found = hit(group.children(), local, slack, false, evaluator, tolerance);
                if found.is_some() {
                    return found;
                }
            }
        }
        hit(&board.nodes, at, slack, deep, evaluator, tolerance)
    }

    /// Those a box dragged over the sheet takes: what it touches, or only what is all
    /// in it.
    pub fn within(&mut self, area: Rect, whole: bool) -> Vec<Id> {
        let Some(board) = self.seen() else {
            return Vec::new();
        };
        let open = board.node(self.view.inside).cloned();
        let nodes = open.as_ref().map_or(&board.nodes[..], |g| g.children());
        nodes
            .iter()
            .filter(|n| !n.hidden && !n.locked)
            .filter(|n| {
                let bounds = ops::node_bounds(&board, n.id, &mut self.evaluator);
                bounds.is_some_and(|b| {
                    let over =
                        b.x0 <= area.x1 && b.x1 >= area.x0 && b.y0 <= area.y1 && b.y1 >= area.y0;
                    let all =
                        b.x0 >= area.x0 && b.x1 <= area.x1 && b.y0 >= area.y0 && b.y1 <= area.y1;
                    if whole { all } else { over }
                })
            })
            .map(|n| n.id)
            .collect()
    }

    /// The box round what is chosen, as it is seen.
    pub fn chosen_bounds(&mut self) -> Option<Rect> {
        let board = self.seen()?;
        ops::bounds(&board, &self.view.chosen, &mut self.evaluator)
    }

    /// The box and the turn of the one node that is chosen, so its handles turn with
    /// it. For several it is the box round all.
    pub fn frame(&mut self) -> Option<(Rect, Affine)> {
        let board = self.seen()?;
        if let [id] = self.view.chosen[..] {
            let node = board.node(id)?;
            let tolerance = Evaluator::tolerance(&board);
            let above = ops::way_to(&board, id, &mut self.evaluator);
            let (flat, way) = self.evaluator.frame(node, tolerance)?;
            return Some((flat, above * way));
        }
        let all = ops::bounds(&board, &self.view.chosen, &mut self.evaluator)?;
        Some((all, Affine::IDENTITY))
    }
}

fn hit(
    nodes: &[Arc<Node>],
    at: Point,
    slack: f64,
    deep: bool,
    evaluator: &mut Evaluator,
    tolerance: f64,
) -> Option<Id> {
    for node in nodes.iter().rev().filter(|n| !n.hidden && !n.locked) {
        let pieces = evaluator.node(node, tolerance);
        if !pieces.iter().any(|p| p.is_at(at, slack)) {
            continue;
        }
        if deep && node.shape().is_none() {
            let way = evaluator.frame(node, tolerance).map(|(_, w)| w);
            let way = way.unwrap_or_default();
            if way.determinant().abs() > 1e-12 {
                let own = way.inverse() * at;
                if let Some(found) = hit(node.children(), own, slack, true, evaluator, tolerance) {
                    return Some(found);
                }
            }
        }
        return Some(node.id);
    }
    None
}

/// Whether two documents are the same. What they share is not looked into.
#[must_use]
pub fn same_document(a: &Document, b: &Document) -> bool {
    a.name == b.name
        && a.family == b.family
        && a.palette == b.palette
        && a.boards.len() == b.boards.len()
        && a.boards.iter().zip(&b.boards).all(|(a, b)| {
            Arc::ptr_eq(a, b)
                || (a.id == b.id
                    && a.name == b.name
                    && a.group == b.group
                    && a.icon == b.icon
                    && a.width.to_bits() == b.width.to_bits()
                    && a.height.to_bits() == b.height.to_bits()
                    && a.ground == b.ground
                    && a.symmetry == b.symmetry
                    && same_nodes(&a.nodes, &b.nodes)
                    && a.motion == b.motion
                    && a.trace == b.trace)
        })
}

fn same_nodes(a: &[Arc<Node>], b: &[Arc<Node>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Arc::ptr_eq(a, b) || a == b)
}

/// Drops from `view` what `document` has no more.
fn tidy(document: &Document, view: &mut View) {
    let Some(board) = document.board(view.board) else {
        *view = View {
            board: document.boards.first().map_or(0, |b| b.id),
            ..View::default()
        };
        return;
    };
    let there = |id: Id| board.node(id).is_some();
    view.chosen.retain(|id| there(*id));
    if view.inside != 0 && !there(view.inside) {
        view.inside = 0;
    }
    if view.pose != REST && board.motion.pose(view.pose).is_none() {
        view.pose = REST;
    }
    let bent = board.node(view.bent).and_then(|n| n.shape());
    if let Some(crate::shape::Shape::Path { subs, .. }) = bent {
        view.knots
            .retain(|(s, k)| subs.get(*s).is_some_and(|s| *k < s.knots.len()));
    } else {
        view.bent = 0;
        view.knots.clear();
    }
}

/// Makes what was changed of `edited`, which is `rest` as `pose` has it, a part of that
/// pose. What was added or taken off is so in all of them.
fn absorb(rest: &Board, edited: &mut Board, pose: Id) {
    let mut own: BTreeMap<Id, Arc<Node>> = BTreeMap::new();
    let mut back: Vec<(Id, Node)> = Vec::new();
    edited.walk(|node| {
        let Some(was) = rest.node(node.id) else {
            return;
        };
        let now = motion::kept(node);
        let mut resting = motion::kept(was);
        // What it is called, and what it is for, is one thing in every pose.
        resting.name.clone_from(&now.name);
        (resting.role, resting.locked, resting.delay) = (now.role, now.locked, now.delay);
        if let (Body::Group { joint, .. }, Body::Group { joint: new, .. }) =
            (&mut resting.body, &now.body)
        {
            if joint.name() != new.name() {
                *joint = *new;
            }
        }
        if now != resting {
            own.insert(node.id, Arc::new(now));
        }
        back.push((node.id, resting));
    });
    for (id, resting) in back {
        edited.change(id, |node| motion::wear(node, resting));
    }
    if let Some(pose) = edited.motion.poses.iter_mut().find(|p| p.id == pose) {
        pose.nodes = own;
    }
}

/// The nodes that are chosen, out of `board`, to be put on another.
#[must_use]
pub fn copy(document: &Document, view: &View, evaluator: &mut Evaluator) -> Option<Document> {
    let board = document.board(view.board)?;
    let seen = motion::posed(board, view.pose);
    let ids = ops::topmost(&seen, &view.chosen);
    if ids.is_empty() {
        return None;
    }
    let mut out = Board::new(
        1,
        crate::paint::copy_text(&seen.name),
        seen.width,
        seen.height,
    );
    out.icon = seen.icon;
    for id in &ids {
        let node = seen.node(*id)?;
        let way = ops::way_to(&seen, *id, evaluator);
        out.nodes.push(if way == Affine::IDENTITY {
            Arc::clone(node)
        } else {
            Arc::new(ops::mapped(node, way, true, evaluator))
        });
    }
    Some(Document {
        name: crate::paint::copy_text(&document.name),
        family: document.family,
        palette: document
            .palette
            .iter()
            .map(|s| crate::doc::Swatch {
                name: crate::paint::copy_text(&s.name),
                light: s.light,
                dark: s.dark,
            })
            .collect(),
        boards: vec![Arc::new(out)],
        next: document.next,
    })
}

/// Puts the nodes of `from`'s first board on the board in front, over what is chosen,
/// and chooses them. With `at` their middle goes there.
pub fn paste(
    document: &mut Document,
    view: &mut View,
    from: &Document,
    at: Option<Point>,
    evaluator: &mut Evaluator,
) {
    let Some(source) = from.boards.first() else {
        return;
    };
    // The colours it is painted with come along when there are none of their name.
    for swatch in &from.palette {
        if !document.palette.iter().any(|s| s.name == swatch.name) && uses(source, &swatch.name) {
            document.palette.push(crate::doc::Swatch {
                name: crate::paint::copy_text(&swatch.name),
                light: swatch.light,
                dark: swatch.dark,
            });
        }
    }
    let mut was = BTreeMap::new();
    let mut nodes = Vec::new();
    for node in &source.nodes {
        let mut node = Arc::clone(node);
        document.renumber(&mut node, &mut was);
        nodes.push(node);
    }
    let ids: Vec<Id> = nodes.iter().map(|n| n.id).collect();
    let inside = view.inside;
    let family = document.family;
    let Some(board) = document.board_mut(view.board) else {
        return;
    };
    let is_icon = board.icon;
    let over = view.chosen.last().copied().and_then(|id| {
        let above = board.above(id);
        (above.last().copied().unwrap_or(0) == inside).then_some(id)
    });
    let place = over.and_then(|id| board.place(id).map(|(_, i)| (id, i + 1)));
    match place {
        Some((id, i)) => {
            if let Some((list, _)) = board.place(id) {
                list.splice(i..i, nodes);
            }
        }
        None => board.nodes.extend(nodes),
    }
    let mut by = kurbo::Vec2::ZERO;
    let whole = Rect::new(0.0, 0.0, board.width, board.height);
    if let Some(bounds) = ops::bounds(board, &ids, evaluator) {
        if let Some(at) = at {
            by = at - bounds.center();
        } else if bounds.intersect(whole).area() <= 0.0 && bounds.area() > 0.0 {
            by = whole.center() - bounds.center();
        }
        // An icon is small, and what comes from a large board is brought to it.
        let far = bounds.width().max(bounds.height());
        if is_icon && !source.icon && far > family.grid * 1.5 {
            let k = family.grid * 0.75 / far;
            let way = Affine::translate(whole.center().to_vec2())
                * Affine::scale(k)
                * Affine::translate(-bounds.center().to_vec2());
            ops::map(board, &ids, way, true, evaluator);
            by = kurbo::Vec2::ZERO;
        }
    }
    if by.hypot2() > 0.0 {
        ops::shift(board, &ids, by, evaluator);
    }
    view.choose(ids);
}

fn uses(board: &Board, name: &str) -> bool {
    let paint_uses = |paint: &crate::paint::Paint| match paint {
        crate::paint::Paint::None => false,
        crate::paint::Paint::Flat(ink) => {
            matches!(ink, crate::paint::Ink::Named(n, _) if n == name)
        }
        crate::paint::Paint::Gradient(g) => g
            .stops
            .iter()
            .any(|s| matches!(&s.ink, crate::paint::Ink::Named(n, _) if n == name)),
    };
    let mut found = paint_uses(&board.ground);
    board.walk(&mut |node: &std::sync::Arc<crate::doc::Node>| {
        if found {
            return;
        }
        found |= paint_uses(&node.fill);
        if let Some(stroke) = &node.stroke {
            found |= paint_uses(&stroke.paint);
        }
    });
    found
}

/// Whether a node at the top of an icon is its drop.
#[must_use]
pub fn is_drop(node: &Node) -> bool {
    node.role != Role::Line
}

/// The nearest knot of a path to `at`, within `slack`.
#[must_use]
pub fn knot_near(subs: &[crate::shape::Sub], at: Point, slack: f64) -> Option<KnotAt> {
    let mut best: Option<(f64, KnotAt)> = None;
    for (s, sub) in subs.iter().enumerate() {
        for (k, knot) in sub.knots.iter().enumerate() {
            let far = knot.at.distance(at);
            if far <= slack && best.is_none_or(|(least, _)| far < least) {
                best = Some((far, (s, k)));
            }
        }
    }
    best.map(|(_, k)| k)
}

/// The side of a path nearest to `at`, within `slack`, and where on it.
#[must_use]
pub fn side_near(subs: &[crate::shape::Sub], at: Point, slack: f64) -> Option<(usize, usize, f64)> {
    let mut best: Option<(f64, (usize, usize, f64))> = None;
    for (s, sub) in subs.iter().enumerate() {
        for k in 0..sub.sides() {
            let Some(side) = sub.side(k) else { continue };
            let (t, far) = geom::nearest(&side, at);
            if far <= slack && best.is_none_or(|(least, _)| far < least) {
                best = Some((far, (s, k, t)));
            }
        }
    }
    best.map(|(_, s)| s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Joint;
    use crate::motion::Pose;
    use crate::paint::{Ink, Paint, Rgba};
    use crate::shape::Shape;
    use kurbo::Vec2;

    fn boxed(id: Id, x: f64) -> Arc<Node> {
        Arc::new(Node {
            fill: Paint::Flat(Ink::Own(Rgba::BLACK)),
            ..Node::new(
                id,
                format!("Box {id}"),
                Body::Shape(Shape::Rect {
                    rect: Rect::new(x, 0.0, x + 10.0, 10.0),
                    radii: [0.0; 4],
                    smooth: 0.0,
                }),
            )
        })
    }

    fn session() -> Session {
        let mut document = Document {
            next: 100,
            ..Document::default()
        };
        let mut board = Board::new(50, "A", 200.0, 200.0);
        board.nodes = vec![boxed(1, 0.0), boxed(2, 40.0)];
        board.motion.poses.push(Pose {
            id: 60,
            name: "Far".into(),
            nodes: BTreeMap::new(),
        });
        document.boards.push(Arc::new(board));
        Session::new(document, Evaluator::new(Arc::default()))
    }

    fn move_by(session: &mut Session, id: Id, x: f64, key: &str) -> bool {
        session.edit("Move", key, |d, v, e| {
            if let Some(board) = d.board_mut(v.board) {
                ops::shift(board, &[id], Vec2::new(x, 0.0), e);
            }
        })
    }

    fn left(session: &mut Session, id: Id) -> f64 {
        let board = session.seen().unwrap();
        ops::node_bounds(&board, id, session.evaluator())
            .unwrap()
            .x0
    }

    #[test]
    fn steps_go_back_and_forth_and_a_run_of_them_is_one() {
        let mut s = session();
        assert!(!s.is_changed() && s.can_undo().is_none());
        for _ in 0..5 {
            assert!(move_by(&mut s, 1, 1.0, "nudge"));
        }
        assert!((left(&mut s, 1) - 5.0).abs() < 1e-9);
        s.settle();
        move_by(&mut s, 1, 1.0, "nudge");
        assert!(s.undo() && (left(&mut s, 1) - 5.0).abs() < 1e-9);
        assert!(s.undo() && left(&mut s, 1).abs() < 1e-9 && !s.undo());
        assert!(!s.is_changed());
        assert!(s.redo() && s.redo() && !s.redo());
        assert!((left(&mut s, 1) - 6.0).abs() < 1e-9);
        assert!(
            !move_by(&mut s, 1, 0.0, ""),
            "nothing changed, so it is no step"
        );
    }

    #[test]
    fn a_drag_is_done_from_its_start_and_can_be_let_go() {
        let mut s = session();
        for x in 1..=9 {
            s.preview(|d, v, e| {
                let board = d.board_mut(v.board).unwrap();
                ops::shift(board, &[1], Vec2::new(f64::from(x), 0.0), e);
            });
        }
        assert!((left(&mut s, 1) - 9.0).abs() < 1e-9);
        s.cancel();
        assert!(left(&mut s, 1).abs() < 1e-9 && s.can_undo().is_none());
        s.preview(|d, v, e| {
            ops::shift(d.board_mut(v.board).unwrap(), &[1], Vec2::new(3.0, 0.0), e);
        });
        s.commit("Move");
        assert_eq!(s.can_undo(), Some("Move"));
    }

    #[test]
    fn what_is_changed_in_a_pose_is_only_there() {
        let mut s = session();
        s.look(|v, _| v.pose = 60);
        move_by(&mut s, 1, 25.0, "");
        assert!((left(&mut s, 1) - 25.0).abs() < 1e-9);
        assert_eq!(s.board().unwrap().motion.poses[0].nodes.len(), 1);
        s.edit("Rename", "", |d, v, _| {
            d.board_mut(v.board)
                .unwrap()
                .change(2, |n| n.name = "Other".into());
        });
        assert_eq!(s.board().unwrap().motion.poses[0].nodes.len(), 1);
        s.look(|v, _| v.pose = REST);
        assert!(left(&mut s, 1).abs() < 1e-9);
        assert_eq!(s.board().unwrap().node(2).unwrap().name, "Other");
        // What is put together in a pose is so in all.
        s.look(|v, _| v.pose = 60);
        s.edit("Group", "", |d, v, e| {
            let made = ops::group(d, v.board, &[1, 2], Joint::None, e);
            v.choose(made.into_iter().collect());
        });
        assert!((left(&mut s, 1) - 25.0).abs() < 1e-9);
        s.look(|v, _| v.pose = REST);
        assert_eq!(s.board().unwrap().nodes.len(), 1);
        assert!(left(&mut s, 1).abs() < 1e-9);
    }

    #[test]
    fn a_press_finds_what_is_over_the_rest() {
        let mut s = session();
        assert_eq!(s.pick(Point::new(45.0, 5.0), 0.0, false), Some(2));
        assert_eq!(s.pick(Point::new(25.0, 5.0), 1.0, false), None);
        s.edit("Group", "", |d, v, e| {
            let made = ops::group(d, v.board, &[1, 2], Joint::None, e);
            v.choose(made.into_iter().collect());
        });
        let group = s.view.chosen[0];
        assert_eq!(s.pick(Point::new(45.0, 5.0), 0.0, false), Some(group));
        assert_eq!(s.pick(Point::new(45.0, 5.0), 0.0, true), Some(2));
        s.look(|v, _| v.inside = group);
        assert_eq!(s.pick(Point::new(45.0, 5.0), 0.0, false), Some(2));
        assert_eq!(s.within(Rect::new(-1.0, -1.0, 45.0, 20.0), true), [1]);
        assert_eq!(s.within(Rect::new(-1.0, -1.0, 45.0, 20.0), false), [1, 2]);
    }

    #[test]
    fn what_is_copied_lands_on_another_board_with_its_colours() {
        let mut s = session();
        s.look(|v, _| v.chosen = vec![2]);
        let view = s.view.duplicate();
        let document = Arc::clone(s.document());
        let held = copy(&document, &view, s.evaluator()).unwrap();
        s.edit("Paste", "", |d, v, e| {
            paste(d, v, &held, Some(Point::new(100.0, 100.0)), e);
        });
        let id = s.view.chosen[0];
        assert!(id != 2 && (left(&mut s, id) - 95.0).abs() < 1e-9);
        assert_eq!(s.board().unwrap().nodes.len(), 3);
        s.undo();
        assert_eq!(s.board().unwrap().nodes.len(), 2);
    }
}
