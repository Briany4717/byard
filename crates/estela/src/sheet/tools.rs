//! What a hand does on the sheet with each tool.
//!
//! A press starts a [`Drag`], a move goes on with it and a release ends it as one step
//! of the undo. While it goes on the document is changed from where it was at the press
//! ([`Session::preview`]), so letting go with Escape leaves nothing behind.
//!
//! [`Session::preview`]: estela_core::session::Session::preview

use std::sync::Arc;

use estela_core::bend::{self, Hand};
use estela_core::doc::{Board, Body, Document, Id, Node, Role, Symmetry};
use estela_core::effect::{Effect, Kind};
use estela_core::eval::Evaluator;
use estela_core::geom::{self, Winding};
use estela_core::ops;
use estela_core::paint::{Ink, Paint, Stroke};
use estela_core::session::{KnotAt, knot_near, side_near};
use estela_core::shape::{Align, Face, Knot, Shape, Sub, Text, Tie};
use estela_core::snap::{Snap, Targets, straight};
use kurbo::{Affine, ParamCurve, Point, Rect, Vec2};

use crate::studio::{Inner, NEAR};
use crate::trace;

/// The step that sets a new text, and the run of those that write one.
const SET_TEXT: &str = "Set a text";
const WRITING: &str = "writing";

/// What is in hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Tool {
    /// Chooses, moves, turns and makes larger.
    #[default]
    Select,
    /// Works on the knots of a path.
    Bend,
    /// Draws a path knot by knot.
    Pen,
    /// Draws what the hand draws.
    Pencil,
    /// Draws a straight line.
    Line,
    /// Draws a rectangle.
    Rect,
    /// Draws an oval.
    Ellipse,
    /// Draws a polygon.
    Ngon,
    /// Draws a star.
    Star,
    /// Draws a round with waves, the form of Byard's mark.
    Lobes,
    /// Draws a drop.
    Drop,
    /// Sets a text.
    Text,
    /// Takes the paint of what is pressed.
    Pick,
    /// Moves the sheet.
    Hand,
}

impl Tool {
    /// Every one, in the order of the bar.
    pub const ALL: [Self; 14] = [
        Self::Select,
        Self::Bend,
        Self::Pen,
        Self::Pencil,
        Self::Line,
        Self::Rect,
        Self::Ellipse,
        Self::Ngon,
        Self::Star,
        Self::Lobes,
        Self::Drop,
        Self::Text,
        Self::Pick,
        Self::Hand,
    ];

    /// Its word, as the views and the commands have it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Bend => "bend",
            Self::Pen => "pen",
            Self::Pencil => "pencil",
            Self::Line => "line",
            Self::Rect => "rect",
            Self::Ellipse => "ellipse",
            Self::Ngon => "ngon",
            Self::Star => "star",
            Self::Lobes => "lobes",
            Self::Drop => "drop",
            Self::Text => "text",
            Self::Pick => "pick",
            Self::Hand => "hand",
        }
    }

    /// The one called `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }
}

/// What a press started.
#[derive(Debug, Clone, Default)]
pub enum Drag {
    /// Nothing.
    #[default]
    None,
    /// The sheet is moved.
    Pan {
        /// Where the pointer was, on the sheet.
        from: Point,
        /// Where the board's corner was.
        corner: Vec2,
    },
    /// A text is written once the hand lets go.
    Write {
        /// Its node.
        text: Id,
    },
    /// What is chosen may be moved, once the hand goes far enough.
    Move {
        /// Where it was pressed, on the board.
        from: Point,
        /// The box of what moves.
        bounds: Rect,
        /// What it settles on.
        targets: Targets,
        /// Whether it has gone far enough.
        moving: bool,
        /// What a release with no move chooses.
        tapped: Option<Id>,
    },
    /// What is chosen is made larger by one of its handles.
    Size {
        /// Which way the handle is from the middle, -1, 0 or 1 of each.
        side: (i8, i8),
        /// The box it had, in its own space.
        frame: Rect,
        /// From that space to the board.
        way: Affine,
        /// What it settles on.
        targets: Targets,
    },
    /// What is chosen is turned.
    Turn {
        /// What it turns about.
        center: Point,
        /// Where the hand started from there, in radians.
        from: f64,
        /// How far it was turned.
        was: f64,
    },
    /// The picture under the board is moved.
    Trace {
        /// Where it was pressed, on the board.
        from: Point,
    },
    /// A box is dragged over what is to be chosen.
    Marquee {
        /// Its first corner, on the board.
        from: Point,
        /// Its other corner.
        to: Point,
        /// What was chosen before.
        with: Vec<Id>,
        /// Whether it takes knots.
        knots: bool,
    },
    /// A shape is drawn from corner to corner.
    Draw {
        /// Its first corner.
        from: Point,
        /// What it settles on.
        targets: Targets,
        /// Whether it has a size.
        moving: bool,
    },
    /// The hand draws.
    Pencil {
        /// Where it went.
        points: Vec<Point>,
    },
    /// The handles of the pen's last knot are pulled.
    Pull {
        /// The knot.
        knot: KnotAt,
    },
    /// Knots are moved.
    Knots {
        /// Where they were taken, in the path's space.
        from: Point,
        /// From that space to the board.
        way: Affine,
        /// What they settle on, on the board.
        targets: Targets,
    },
    /// A handle of a knot is moved.
    Handle {
        /// The knot.
        knot: KnotAt,
        /// Which of its two.
        hand: Hand,
        /// From the path's space to the board.
        way: Affine,
    },
    /// A side is bent.
    Side {
        /// The knot it starts from.
        knot: KnotAt,
        /// Where on it.
        t: f64,
        /// From the path's space to the board.
        way: Affine,
    },
    /// The corners of a rectangle are rounded.
    Round {
        /// From its space to the board.
        way: Affine,
    },
    /// An end of a gradient is moved.
    Ramp {
        /// Whether it is the far end.
        end: bool,
        /// From the shape's space to the board.
        way: Affine,
    },
}

/// What else the keys and the mouse say of a press.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Mods {
    /// Shift: more than one, or held to a direction or a shape.
    pub shift: bool,
    /// Alt: from the middle, or a copy.
    pub alt: bool,
    /// The platform's own key: through groups, and free of what settles.
    pub command: bool,
    /// How many times it was pressed in a row.
    pub clicks: u8,
}

/// What is under the pointer of what is chosen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grip {
    /// A handle that makes it larger.
    Size(i8, i8),
    /// The room outside of a corner, which turns it.
    Turn(i8, i8),
    /// The dot that rounds the corners of a rectangle.
    Round,
    /// An end of the gradient it is filled with.
    Ramp(bool),
}

/// The handles round a box, by which way each is from the middle.
pub const GRIPS: [(i8, i8); 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
];

/// Where handle `(x, y)` of `frame` is.
#[must_use]
pub fn grip_at(frame: Rect, (x, y): (i8, i8)) -> Point {
    let c = frame.center();
    Point::new(
        c.x + f64::from(x) * frame.width() / 2.0,
        c.y + f64::from(y) * frame.height() / 2.0,
    )
}

/// Where the dot that rounds the corners of a rectangle is: in from its first corner by
/// its radius, and never under the handle there.
#[must_use]
pub fn round_at(rect: Rect, radius: f64, zoom: f64) -> Point {
    let most = rect.width().min(rect.height()) / 2.0;
    let least = (14.0 / zoom).min(most);
    let in_ = radius.clamp(least, most.max(least));
    Point::new(rect.x0 + in_, rect.y0 + in_)
}

/// The ends of a linear or a radial gradient over `area`.
#[must_use]
pub fn ramp_ends(g: &estela_core::paint::Gradient, area: Rect) -> Option<(Point, Point)> {
    use estela_core::paint::Sweep;
    let at = |x: f64, y: f64| Point::new(area.x0 + x * area.width(), area.y0 + y * area.height());
    match g.sweep {
        Sweep::Linear => {
            let way = Vec2::from_angle(g.angle.to_radians());
            let reach = way.x.abs() * 0.5 + way.y.abs() * 0.5;
            Some((
                at(0.5 - way.x * reach, 0.5 - way.y * reach),
                at(0.5 + way.x * reach, 0.5 + way.y * reach),
            ))
        }
        Sweep::Radial | Sweep::Conic => {
            let c = at(g.center.0, g.center.1);
            let long = area.width().max(area.height()) / 2.0;
            let (far, angle) = if g.sweep == Sweep::Radial {
                (g.radius * long, 0.0)
            } else {
                (long, g.angle.to_radians())
            };
            Some((c, c + Vec2::from_angle(angle) * far))
        }
        Sweep::Along => None,
    }
}

/// The path that is worked on: its lines, and the way from its space to the board.
#[must_use]
pub fn bent(inner: &mut Inner) -> Option<(Vec<Sub>, Affine)> {
    let (node, way) = bent_node(inner)?;
    let subs = path_subs(&node)?;
    Some((subs.iter().map(Sub::duplicate).collect(), way))
}

/// The path node that is worked on, and the way from its space to the board.
#[must_use]
pub(super) fn bent_node(inner: &mut Inner) -> Option<(Arc<Node>, Affine)> {
    let id = inner.session.view.bent;
    if id == 0 {
        return None;
    }
    let board = inner.session.seen()?;
    node_way(&board, id, inner.session.evaluator())
}

/// The `Sub` slice inside a path node.
pub(super) fn path_subs(node: &Node) -> Option<&[Sub]> {
    match node.shape() {
        Some(Shape::Path { subs, .. }) => Some(subs.as_slice()),
        _ => None,
    }
}

/// Path node `id` and the way from its space to the board.
fn node_way(board: &Board, id: Id, evaluator: &mut Evaluator) -> Option<(Arc<Node>, Affine)> {
    let node = board.node(id)?;
    if !matches!(node.shape(), Some(Shape::Path { .. })) {
        return None;
    }
    let node = Arc::clone(node);
    let above = ops::way_to(board, id, evaluator);
    let own = evaluator
        .frame(&node, Evaluator::tolerance(board))
        .map(|(_, way)| way)
        .unwrap_or_default();
    Some((node, above * own))
}

/// Changes the lines of path `id` with `change`, keeping the rest of it where it is
/// seen: a path that is turned about its middle has another middle when it changes.
fn change_path(
    board: &mut Board,
    id: Id,
    evaluator: &mut Evaluator,
    change: impl FnOnce(&mut Vec<Sub>),
) {
    let Some(node) = board.node(id) else { return };
    let turned = node.turn.abs() > 1e-9 || (node.scale - 1.0).abs() > 1e-9;
    let pivot = (turned && node.pivot.is_none()).then(|| ops::pivot(node, evaluator));
    board.change(id, |node| {
        if pivot.is_some() {
            node.pivot = pivot;
        }
        if let Body::Shape(Shape::Path { subs, .. }) = &mut node.body {
            change(subs);
        }
    });
}

/// The effect that draws what is drawn round the middle of the board as many times as
/// its symmetry says.
fn symmetric(symmetry: Symmetry, center: Point) -> Vec<Effect> {
    let mut out = Vec::new();
    if symmetry.mirror {
        let mut mirror = Effect::new(Kind::Mirror, center);
        mirror.set("angle", 90.0);
        out.push(mirror);
    }
    if symmetry.around > 1 {
        let mut around = Effect::new(Kind::Around, center);
        around.set("count", f64::from(symmetry.around));
        out.push(around);
    }
    out
}

/// Puts a new node on the board, over the rest of the group that is open, and chooses
/// it.
fn put(
    document: &mut Document,
    board: Id,
    inside: Id,
    make: impl FnOnce(Id) -> Node,
) -> Option<Id> {
    let id = document.fresh();
    let mut node = make(id);
    let board = document.board_mut(board)?;
    if board.symmetry.is_on() && node.role == Role::Line {
        node.effects = symmetric(board.symmetry, board.center());
    }
    let mut node = Some(Arc::new(node));
    if inside != 0 {
        board.change(inside, |group| {
            if let Body::Group { nodes, .. } = &mut group.body {
                nodes.extend(node.take());
            }
        });
    }
    board.nodes.extend(node);
    Some(id)
}

impl Inner {
    /// What a drag of something settles on: what is on the board but `but`.
    fn targets(&mut self, but: &[Id]) -> Targets {
        let looks = self.looks;
        let grid = looks.snap_grid.then_some(looks.step);
        let Some(board) = self.session.seen() else {
            return Targets::default();
        };
        let area = Rect::new(0.0, 0.0, board.width, board.height);
        if !looks.snap {
            return Targets {
                board: Rect::new(f64::MAX, f64::MAX, f64::MAX, f64::MAX),
                grid,
                ..Targets::default()
            };
        }
        let evaluator = self.session.evaluator();
        let boxes = board
            .nodes
            .iter()
            .filter(|n| !n.hidden && !but.contains(&n.id))
            .filter(|n| {
                !but.iter()
                    .any(|b| estela_core::doc::find(n.children(), *b).is_some())
            })
            .filter_map(|n| ops::node_bounds(&board, n.id, evaluator))
            .collect();
        let grid = if board.icon {
            // An icon is drawn by quarters of a unit.
            Some(grid.unwrap_or(0.25))
        } else {
            grid
        };
        Targets {
            boxes,
            points: Vec::new(),
            board: area,
            grid,
        }
    }

    /// The ends and corners of the other lines, for a line to end on.
    fn knots_of_others(&mut self, but: Id) -> Vec<Point> {
        let Some(board) = self.session.seen() else {
            return Vec::new();
        };
        let evaluator = self.session.evaluator();
        let mut ids = Vec::new();
        board.walk(|n| {
            if n.id != but && !n.hidden {
                ids.push(n.id);
            }
        });
        let mut out = Vec::new();
        for id in ids {
            if let Some((node, way)) = node_way(&board, id, evaluator) {
                if let Some(subs) = path_subs(&node) {
                    out.extend(subs.iter().flat_map(|s| &s.knots).map(|k| way * k.at));
                }
            }
        }
        out
    }

    /// Where `at` settles, and draws what it settled on.
    fn settle(&mut self, targets: &Targets, at: Point, free: bool) -> Point {
        if free {
            self.guides.clear();
            return at;
        }
        let snap = targets.settle_point(at, self.slack());
        self.guides = snap.guides;
        at + snap.by
    }

    /// What is under `at`, a point of the sheet, of the handles of what is chosen.
    pub fn grip(&mut self, at: Point) -> Option<Grip> {
        if self.tool != Tool::Select || self.session.view.chosen.is_empty() {
            return None;
        }
        let zoom = self.camera.zoom;
        let to_sheet = self.camera.way();
        let (frame, way) = self.session.frame()?;
        if let Some(node) = self.one() {
            if let Paint::Gradient(g) = &node.fill {
                if let Some((a, b)) = node.shape().and_then(|s| ramp_ends(g, s.path_bounds())) {
                    for (p, end) in [(b, true), (a, false)] {
                        if (to_sheet * way * p).distance(at) <= NEAR + 1.0 {
                            return Some(Grip::Ramp(end));
                        }
                    }
                }
            }
            if let Some(Shape::Rect { rect, radii, .. }) = node.shape() {
                let own = zoom * way.determinant().abs().sqrt();
                let dot = to_sheet * way * round_at(*rect, radii[0], own);
                if rect.width().min(rect.height()) * own > 40.0 && dot.distance(at) <= NEAR {
                    return Some(Grip::Round);
                }
            }
        }
        let all = to_sheet * way;
        for (x, y) in GRIPS {
            let p = all * grip_at(frame, (x, y));
            if p.distance(at) <= NEAR + 1.0 {
                return Some(Grip::Size(x, y));
            }
        }
        // A whole side can be taken, and not only its middle.
        let corners = GRIPS
            .iter()
            .step_by(2)
            .map(|g| all * grip_at(frame, *g))
            .collect::<Vec<_>>();
        for (i, side) in [(0, -1), (1, 0), (0, 1), (-1, 0)].into_iter().enumerate() {
            let line = kurbo::Line::new(corners[i], corners[(i + 1) % 4]);
            let (_, far) = geom::nearest(&kurbo::PathSeg::Line(line), at);
            if far <= NEAR * 0.6 && line.p0.distance(line.p1) > 24.0 {
                return Some(Grip::Size(side.0, side.1));
            }
        }
        for (x, y) in GRIPS.into_iter().step_by(2) {
            let p = all * grip_at(frame, (x, y));
            let out = p - all * frame.center();
            if p.distance(at) <= 22.0 && (at - p).dot(out) > 0.0 {
                return Some(Grip::Turn(x, y));
            }
        }
        None
    }

    /// A press at `at`, a point of the sheet.
    pub fn press(&mut self, at: Point, mods: Mods) {
        if !self.open {
            return;
        }
        self.guides.clear();
        self.end_writing();
        let on_board = self.camera.board(at);
        match self.tool {
            Tool::Hand => {
                self.drag = Drag::Pan {
                    from: at,
                    corner: self.camera.corner,
                };
            }
            Tool::Select => self.press_select(at, on_board, mods),
            Tool::Bend => self.press_bend(on_board, mods),
            Tool::Pen => self.press_pen(on_board, mods),
            Tool::Pencil => {
                self.still();
                self.drag = Drag::Pencil {
                    points: vec![on_board],
                };
            }
            Tool::Pick => {
                self.pick_look(on_board);
            }
            Tool::Text => self.press_text(on_board),
            Tool::Line
            | Tool::Rect
            | Tool::Ellipse
            | Tool::Ngon
            | Tool::Star
            | Tool::Lobes
            | Tool::Drop => {
                self.still();
                let mut targets = self.targets(&[]);
                if self.tool == Tool::Line {
                    targets.points = self.knots_of_others(0);
                }
                let from = self.settle(&targets, on_board, mods.command);
                self.drag = Drag::Draw {
                    from,
                    targets,
                    moving: false,
                };
            }
        }
    }

    fn press_select(&mut self, at: Point, on_board: Point, mods: Mods) {
        let grip = self.grip(at);
        if let (Some(grip), true) = (grip, mods.clicks < 2) {
            self.still();
            self.press_grip(grip, on_board);
            return;
        }
        let slack = self.slack();
        let found = self.session.pick(on_board, slack * 0.5, mods.command);
        if mods.clicks >= 2 {
            self.enter(on_board, found);
            return;
        }
        let chosen = self.session.view.chosen.contains(&found.unwrap_or(0));
        match found {
            Some(id) if mods.shift => {
                self.session.look(|v, _| {
                    if chosen {
                        v.chosen.retain(|c| *c != id);
                    } else {
                        v.chosen.push(id);
                    }
                });
            }
            Some(id) => {
                if !chosen {
                    self.session.look(|v, d| {
                        v.choose(vec![id]);
                        // A press outside of the open group closes it.
                        let above = d.board(v.board).map(|b| b.above(id));
                        if !above.is_some_and(|a| a.contains(&v.inside)) {
                            v.inside = 0;
                        }
                    });
                }
                let ids = Vec::from(self.session.view.chosen.as_slice());
                let targets = self.targets(&ids);
                let bounds = self.session.chosen_bounds().unwrap_or(Rect::ZERO);
                self.drag = Drag::Move {
                    from: on_board,
                    bounds,
                    targets,
                    moving: false,
                    tapped: chosen.then_some(id),
                };
            }
            None => {
                let with = if mods.shift {
                    Vec::from(self.session.view.chosen.as_slice())
                } else {
                    Vec::new()
                };
                if !mods.shift {
                    self.session.look(|v, _| {
                        v.choose(Vec::new());
                        v.inside = 0;
                    });
                }
                if !mods.shift && self.on_trace(on_board) {
                    self.still();
                    self.drag = Drag::Trace { from: on_board };
                    return;
                }
                self.drag = Drag::Marquee {
                    from: on_board,
                    to: on_board,
                    with,
                    knots: false,
                };
            }
        }
    }

    /// Whether `at` is on the picture under the board, and a hand may move that.
    #[must_use]
    pub fn on_trace(&self, at: Point) -> bool {
        self.session.board().is_some_and(|b| {
            let free = b.trace.as_ref().is_some_and(|t| !t.locked);
            free && trace::place(b).is_some_and(|place| place.contains(at))
        })
    }

    /// A double click: a group opens, a path shows its knots and a text is written.
    fn enter(&mut self, at: Point, found: Option<Id>) {
        let Some(node) = found.and_then(|id| self.session.board()?.node(id).map(Arc::clone)) else {
            return;
        };
        self.drag = Drag::None;
        match &node.body {
            Body::Group { .. } => {
                self.session.look(|v, _| v.inside = node.id);
                let slack = self.slack();
                let inner = self.session.pick(at, slack * 0.5, false);
                self.session
                    .look(|v, _| v.choose(inner.filter(|i| *i != node.id).into_iter().collect()));
            }
            Body::Shape(Shape::Path { .. }) => {
                self.tool = Tool::Bend;
                self.session.look(|v, _| {
                    v.choose(vec![node.id]);
                    v.bent = node.id;
                });
            }
            Body::Shape(Shape::Text(_)) => self.start_writing(node.id),
            Body::Shape(_) => self.session.look(|v, _| v.choose(vec![node.id])),
        }
    }

    fn start_writing(&mut self, id: Id) {
        self.session.settle();
        self.session.look(|v, _| v.choose(vec![id]));
        self.tool = Tool::Select;
        self.drag = Drag::Write { text: id };
    }

    /// The text that is being written, when it is what is chosen.
    #[must_use]
    pub fn written(&self) -> Option<&Text> {
        if self.writing == 0 || self.session.view.chosen != [self.writing] {
            return None;
        }
        match self.session.board()?.node(self.writing)?.shape() {
            Some(Shape::Text(text)) => Some(text),
            _ => None,
        }
    }

    /// Says what the text that is being written says now. All that is written of it is
    /// one step.
    pub fn write(&mut self, says: &str) {
        if self.written().is_none_or(|t| t.text == says) {
            return;
        }
        let id = self.writing;
        self.session.edit("Write", WRITING, |d, v, _| {
            let change = |n: &mut Node| {
                if let Body::Shape(Shape::Text(t)) = &mut n.body {
                    t.text = says.to_string();
                }
            };
            if let Some(board) = d.board_mut(v.board) {
                board.change(id, change);
            }
        });
    }

    /// Ends the text that is being written. One that says nothing is not kept.
    pub fn end_writing(&mut self) {
        let id = std::mem::take(&mut self.writing);
        if id == 0 {
            return;
        }
        let text = self.session.board().and_then(|b| b.node(id)?.shape());
        if matches!(text, Some(Shape::Text(t)) if t.text.trim().is_empty()) {
            if self.session.can_undo() == Some(SET_TEXT) {
                self.session.undo();
            } else {
                self.session.edit("Write", WRITING, |d, v, _| {
                    if let Some(board) = d.board_mut(v.board) {
                        ops::remove(board, &[id]);
                        ops::forget(board);
                    }
                    v.choose(Vec::new());
                });
            }
        }
        self.session.settle();
    }

    fn press_grip(&mut self, grip: Grip, on_board: Point) {
        let Some((frame, way)) = self.session.frame() else {
            return;
        };
        match grip {
            Grip::Size(x, y) => {
                let ids = Vec::from(self.session.view.chosen.as_slice());
                let targets = self.targets(&ids);
                self.drag = Drag::Size {
                    side: (x, y),
                    frame,
                    way,
                    targets,
                };
            }
            Grip::Turn(..) => {
                let one = self.one();
                let center = one
                    .as_ref()
                    .and_then(|n| n.pivot)
                    .map_or_else(|| way * frame.center(), |p| way * p);
                self.drag = Drag::Turn {
                    center,
                    from: (on_board - center).atan2(),
                    was: one.map_or(0.0, |n| n.turn),
                };
            }
            Grip::Round => self.drag = Drag::Round { way },
            Grip::Ramp(end) => self.drag = Drag::Ramp { end, way },
        }
    }

    fn press_bend(&mut self, at: Point, mods: Mods) {
        self.still();
        let slack = self.slack();
        if let Some((node, way)) = bent_node(self) {
            let Some(subs) = path_subs(&node) else {
                self.press_beside_knots(at, mods);
                return;
            };
            let own = way.inverse() * at;
            let near = slack / way.determinant().abs().sqrt().max(1e-9);
            // The handles of the chosen knots are over the rest.
            for (s, k) in &self.session.view.knots {
                let Some(knot) = subs.get(*s).and_then(|s| s.knots.get(*k)) else {
                    continue;
                };
                for (hand, v) in [(Hand::After, knot.after), (Hand::Before, knot.before)] {
                    if v.hypot() > 1e-9 && (knot.at + v).distance(own) <= near {
                        self.drag = Drag::Handle {
                            knot: (*s, *k),
                            hand,
                            way,
                        };
                        return;
                    }
                }
            }
            if let Some(knot) = knot_near(subs, own, near * 1.2) {
                if mods.clicks >= 2 || mods.alt {
                    // A corner becomes smooth, and the other way round.
                    let smooth = subs[knot.0].knots[knot.1].tie == Tie::Corner;
                    self.session.look(|v, _| v.knots = vec![knot]);
                    self.tie_knots(if smooth { Tie::Smooth } else { Tie::Corner });
                    return;
                }
                self.session.look(|v, _| {
                    let there = v.knots.contains(&knot);
                    match (mods.shift, there) {
                        (true, true) => v.knots.retain(|k| *k != knot),
                        (true, false) => v.knots.push(knot),
                        (false, false) => v.knots = vec![knot],
                        (false, true) => {}
                    }
                });
                let bent = self.session.view.bent;
                let mut targets = self.targets(&[bent]);
                targets.points = self.knots_of_others(bent);
                let held = &self.session.view.knots;
                for (s, sub) in subs.iter().enumerate() {
                    for (k, knot) in sub.knots.iter().enumerate() {
                        if !held.contains(&(s, k)) {
                            targets.points.push(way * knot.at);
                        }
                    }
                }
                self.drag = Drag::Knots {
                    from: subs[knot.0].knots[knot.1].at,
                    way,
                    targets,
                };
                return;
            }
            if let Some((s, k, t)) = side_near(subs, own, near) {
                if mods.clicks >= 2 {
                    let id = self.session.view.bent;
                    self.session.edit("Add a knot", "", |d, v, e| {
                        if let Some(board) = d.board_mut(v.board) {
                            let mut made = None;
                            change_path(board, id, e, |subs| made = bend::add(subs, (s, k), t));
                            v.knots = made.into_iter().collect();
                        }
                    });
                    return;
                }
                let count = subs[s].knots.len();
                self.session
                    .look(|v, _| v.knots = vec![(s, k), (s, (k + 1) % count)]);
                self.drag = Drag::Side {
                    knot: (s, k),
                    t,
                    way,
                };
                return;
            }
        }
        self.press_beside_knots(at, mods);
    }

    /// Another path is bent from now on, or with nothing there a box over knots begins.
    fn press_beside_knots(&mut self, at: Point, mods: Mods) {
        let slack = self.slack();
        let found = self.session.pick(at, slack * 0.5, true);
        let node = found.and_then(|id| self.session.board()?.node(id).map(Arc::clone));
        match node {
            Some(node) if node.id != self.session.view.bent => {
                if !matches!(
                    node.shape(),
                    Some(Shape::Path { .. } | Shape::Text(_)) | None
                ) {
                    // Its knots are there as soon as it is a path.
                    let id = node.id;
                    self.session.edit("Make it a path", "", |d, v, e| {
                        if let Some(board) = d.board_mut(v.board) {
                            ops::to_path(board, &[id], e);
                        }
                    });
                }
                self.session.look(|v, _| {
                    v.choose(vec![node.id]);
                    v.bent = node.id;
                });
            }
            _ => {
                if !mods.shift {
                    self.session.look(|v, _| v.knots.clear());
                }
                self.drag = Drag::Marquee {
                    from: at,
                    to: at,
                    with: Vec::new(),
                    knots: true,
                };
            }
        }
    }

    /// Ties the chosen knots.
    pub fn tie_knots(&mut self, tie: Tie) {
        self.edit_knots("Change the knots", |subs, knots| {
            bend::tie(subs, knots, tie);
        });
    }

    /// Changes the path that is worked on, as one step.
    pub fn edit_knots(&mut self, says: &str, change: impl FnOnce(&mut Vec<Sub>, &[KnotAt])) {
        self.edit_knots_as(says, "", change);
    }

    /// The same, where steps with one `key` in a row are one.
    pub fn edit_knots_as(
        &mut self,
        says: &str,
        key: &str,
        change: impl FnOnce(&mut Vec<Sub>, &[KnotAt]),
    ) {
        self.session.edit(says, key, |d, v, e| {
            let id = v.bent;
            if let Some(board) = d.board_mut(v.board) {
                change_path(board, id, e, |subs| change(subs, &v.knots));
                let empty = matches!(
                    board.node(id).and_then(|n| n.shape()),
                    Some(Shape::Path { subs, .. }) if subs.is_empty()
                );
                if empty {
                    ops::remove(board, &[id]);
                }
            }
        });
    }

    fn press_pen(&mut self, at: Point, mods: Mods) {
        self.still();
        let pen = self.pen;
        let mut targets = self.targets(&[pen]);
        targets.points = self.knots_of_others(pen);
        let board = self.session.seen();
        let drawn = board
            .as_ref()
            .and_then(|b| node_way(b, pen, self.session.evaluator()));
        let slack = self.slack();
        let Some((node, way)) = drawn else {
            // A press on an end of a line goes on with it.
            if let Some(id) = self.end_at(at, slack * 1.3) {
                self.pen = id;
                self.session.look(|v, _| {
                    v.choose(vec![id]);
                    v.bent = id;
                });
                return;
            }
            let at = self.settle(&targets, at, mods.command);
            self.start_line(vec![Knot::corner(at)]);
            self.drag = Drag::Pull { knot: (0, 0) };
            return;
        };
        let Some(subs) = path_subs(&node) else {
            return;
        };
        let last = subs.len() - 1;
        let sub = &subs[last];
        let own = way.inverse() * at;
        let near = slack * 1.3;
        if sub.knots.len() > 1 && sub.knots[0].at.distance(own) <= near {
            // Back at the start, it is closed.
            self.session.edit("Close the line", "", |d, v, e| {
                if let Some(board) = d.board_mut(v.board) {
                    change_path(board, pen, e, |subs| subs[last].closed = true);
                }
            });
            self.drag = Drag::Pull { knot: (last, 0) };
            return;
        }
        let end = sub.knots[sub.knots.len() - 1];
        if end.at.distance(own) <= near {
            // On the last one: its handle goes, so what comes next is a corner.
            self.session.edit("Make a corner", "", |d, v, e| {
                if let Some(board) = d.board_mut(v.board) {
                    change_path(board, pen, e, |subs| {
                        if let Some(knot) = subs[last].knots.last_mut() {
                            knot.after = Vec2::ZERO;
                            knot.tie = Tie::Corner;
                        }
                    });
                }
            });
            return;
        }
        let mut at = self.settle(&targets, at, mods.command);
        if mods.shift {
            let from = way * end.at;
            at = from + straight(at - from, 8);
        }
        let own = way.inverse() * at;
        let mut made = (last, 0);
        self.session.edit("Draw", "", |d, v, e| {
            if let Some(board) = d.board_mut(v.board) {
                change_path(board, pen, e, |subs| {
                    subs[last].knots.push(Knot::corner(own));
                    made.1 = subs[last].knots.len() - 1;
                });
            }
            v.bent = pen;
            v.knots = vec![made];
        });
        self.drag = Drag::Pull { knot: made };
    }

    /// The open line with an end at `at`, turned so that the end is its last.
    fn end_at(&mut self, at: Point, slack: f64) -> Option<Id> {
        let board = self.session.seen()?;
        let mut ids = Vec::new();
        board.walk(|n| {
            if !n.hidden && !n.locked {
                ids.push(n.id);
            }
        });
        for id in ids.into_iter().rev() {
            let Some((node, way)) = node_way(&board, id, self.session.evaluator()) else {
                continue;
            };
            let Some(subs) = path_subs(&node) else {
                continue;
            };
            let Some(sub) = subs.last().filter(|s| !s.closed && subs.len() == 1) else {
                continue;
            };
            let end = |k: Option<&Knot>| k.is_some_and(|k| (way * k.at).distance(at) <= slack);
            if end(sub.knots.last()) {
                return Some(id);
            }
            if end(sub.knots.first()) {
                self.session.edit("Turn the line round", "", |d, v, e| {
                    if let Some(board) = d.board_mut(v.board) {
                        change_path(board, id, e, |subs| subs[0].reverse());
                    }
                });
                return Some(id);
            }
        }
        None
    }

    /// Starts a new line of `knots` with the pen.
    fn start_line(&mut self, knots: Vec<Knot>) {
        let look = self.line_look();
        let mut made = None;
        self.session.edit("Draw", "", |d, v, _| {
            made = put(d, v.board, v.inside, |id| Node {
                stroke: Some(look),
                ..Node::new(
                    id,
                    "Path",
                    Body::Shape(Shape::Path {
                        subs: vec![Sub {
                            knots,
                            closed: false,
                        }],
                        winding: Winding::NonZero,
                    }),
                )
            });
            v.choose(made.into_iter().collect());
            v.bent = made.unwrap_or(0);
            v.knots = vec![(0, 0)];
        });
        self.pen = made.unwrap_or(0);
    }

    /// The paint a line gets: the one in hand, or the ink when that is of a fill.
    fn line_look(&self) -> Stroke {
        if let Some(stroke) = &self.look.stroke {
            return stroke.duplicate();
        }
        let ink = self.look.fill.first().map(Ink::duplicate);
        let ink = ink.unwrap_or_else(|| Ink::Named("ink".into(), 255));
        Stroke::new(ink, self.line_width())
    }

    /// How wide a line is on this board when nobody says.
    #[must_use]
    pub fn line_width(&self) -> f64 {
        let board = self.session.board();
        if board.is_some_and(|b| b.icon) {
            return self.session.document().family.stroke;
        }
        let side = board.map_or(512.0, |b| b.width.max(b.height));
        (side / 64.0).round().max(1.0)
    }

    fn press_text(&mut self, at: Point) {
        self.still();
        let slack = self.slack();
        let found = self.session.pick(at, slack, true);
        let is_text = |id: &Id| {
            let node = self.session.board().and_then(|b| b.node(*id));
            matches!(node.and_then(|n| n.shape()), Some(Shape::Text(_)))
        };
        if let Some(id) = found.filter(is_text) {
            self.start_writing(id);
            return;
        }
        let fill = if self.look.fill.is_some() {
            self.look.fill.duplicate()
        } else {
            Paint::Flat(Ink::Named("ink".into(), 255))
        };
        let side = self
            .session
            .board()
            .map_or(512.0, |b| b.width.max(b.height));
        let high = (side / 8.0).round().max(4.0);
        self.session.edit(SET_TEXT, WRITING, |d, v, _| {
            let made = put(d, v.board, v.inside, |id| Node {
                fill,
                ..Node::new(
                    id,
                    "Text",
                    Body::Shape(Shape::Text(Text {
                        at,
                        text: String::new(),
                        size: high,
                        weight: 600.0,
                        face: Face::Sans,
                        align: Align::Start,
                    })),
                )
            });
            v.choose(made.into_iter().collect());
        });
        self.drag = Drag::Write {
            text: self.session.view.chosen.first().copied().unwrap_or(0),
        };
        self.tool = Tool::Select;
    }

    /// Takes the paint of what is at `at`, and gives it to what is chosen.
    fn pick_look(&mut self, at: Point) {
        let slack = self.slack();
        let Some(id) = self.session.pick(at, slack, true) else {
            return;
        };
        let Some(node) = self.session.seen().and_then(|b| b.node(id).map(Arc::clone)) else {
            return;
        };
        self.look.fill = node.fill.duplicate();
        self.look.stroke = node.stroke.as_ref().map(Stroke::duplicate);
        self.edit("Take the paint", "", |board, chosen, _| {
            for id in chosen.iter() {
                board.change(*id, |n| {
                    n.fill = node.fill.duplicate();
                    n.stroke = node.stroke.as_ref().map(Stroke::duplicate);
                });
            }
        });
        self.tool = Tool::Select;
    }

    /// The pointer moved to `at`, a point of the sheet.
    pub fn moved(&mut self, at: Point, mods: Mods) {
        let on_board = self.camera.board(at);
        self.pointer = Some(on_board);
        let drag = std::mem::take(&mut self.drag);
        self.drag = self.go_on(drag, at, on_board, mods);
    }

    #[allow(clippy::too_many_lines, reason = "one arm for each thing a hand drags")]
    fn go_on(&mut self, drag: Drag, at: Point, on_board: Point, mods: Mods) -> Drag {
        match drag {
            Drag::None => {
                if matches!(self.tool, Tool::Select | Tool::Pick) && self.open {
                    let slack = self.slack();
                    let deep = mods.command || self.tool == Tool::Pick;
                    self.hover = self.session.pick(on_board, slack * 0.5, deep).unwrap_or(0);
                } else {
                    self.hover = 0;
                }
                if self.pen != 0 && self.tool == Tool::Pen {
                    let mut targets = self.targets(&[self.pen]);
                    targets.points = self.knots_of_others(self.pen);
                    let settled = self.settle(&targets, on_board, mods.command);
                    self.pointer = Some(settled);
                } else if !self.guides.is_empty() {
                    self.guides.clear();
                }
                Drag::None
            }
            Drag::Write { text } => Drag::Write { text },
            Drag::Pan { from, corner } => {
                self.camera.corner = corner + (at - from);
                self.camera.fitted = false;
                Drag::Pan { from, corner }
            }
            Drag::Move {
                from,
                bounds,
                targets,
                moving,
                tapped,
            } => {
                let way = on_board - from;
                let moving = moving || way.hypot() * self.camera.zoom > 3.0;
                if moving {
                    self.still();
                    self.move_by(way, bounds, &targets, mods);
                }
                Drag::Move {
                    from,
                    bounds,
                    targets,
                    moving,
                    tapped,
                }
            }
            Drag::Size {
                side,
                frame,
                way,
                targets,
            } => {
                self.size_to(on_board, side, frame, way, &targets, mods);
                Drag::Size {
                    side,
                    frame,
                    way,
                    targets,
                }
            }
            Drag::Turn { center, from, was } => {
                let mut by = ((on_board - center).atan2() - from).to_degrees();
                // To whole numbers of degrees, and with Shift to steps of fifteen.
                let step = if mods.shift { 15.0 } else { 1.0 };
                by = ((was + by) / step).round() * step - was;
                let turn = Affine::rotate_about(by.to_radians(), center);
                self.session.preview(|d, v, e| {
                    if let Some(board) = d.board_mut(v.board) {
                        ops::map(board, &v.chosen, turn, false, e);
                        for &id in &v.chosen {
                            board.change(id, |n| {
                                let short = (n.turn + 180.0).rem_euclid(360.0) - 180.0;
                                n.turn = (short * 1000.0).round() / 1000.0;
                            });
                        }
                    }
                });
                Drag::Turn { center, from, was }
            }
            Drag::Trace { from } => {
                let way = on_board - from;
                self.session.preview(|d, v, _| {
                    let trace = d.board_mut(v.board).and_then(|b| b.trace.as_mut());
                    if let Some(trace) = trace {
                        trace.x += way.x;
                        trace.y += way.y;
                    }
                });
                Drag::Trace { from }
            }
            Drag::Marquee {
                from, with, knots, ..
            } => {
                let area = Rect::from_points(from, on_board);
                if knots {
                    if let Some((node, way)) = bent_node(self) {
                        if let Some(subs) = path_subs(&node) {
                            let mut found = Vec::new();
                            for (s, sub) in subs.iter().enumerate() {
                                for (k, knot) in sub.knots.iter().enumerate() {
                                    if area.contains(way * knot.at) {
                                        found.push((s, k));
                                    }
                                }
                            }
                            self.session.look(|v, _| v.knots = found);
                        }
                    }
                } else {
                    // With Alt only what is all in it.
                    let found = self.session.within(area, mods.alt);
                    let mut all = Vec::with_capacity(with.len() + found.len());
                    all.extend_from_slice(&with);
                    all.extend(found.into_iter().filter(|id| !with.contains(id)));
                    self.session.look(|v, _| v.choose(all));
                }
                Drag::Marquee {
                    from,
                    to: on_board,
                    with,
                    knots,
                }
            }
            Drag::Draw {
                from,
                targets,
                moving,
            } => {
                let far = (on_board - from).hypot() * self.camera.zoom;
                let moving = moving || far > 2.0;
                if moving {
                    let to = self.settle(&targets, on_board, mods.command);
                    self.draw_shape(from, to, mods);
                }
                Drag::Draw {
                    from,
                    targets,
                    moving,
                }
            }
            Drag::Pencil { mut points } => {
                let far = points
                    .last()
                    .is_none_or(|p| p.distance(on_board) * self.camera.zoom > 1.0);
                if far {
                    points.push(on_board);
                }
                Drag::Pencil { points }
            }
            Drag::Pull { knot } => {
                let pen = self.pen;
                self.session.preview(|d, v, e| {
                    if let Some(board) = d.board_mut(v.board) {
                        let Some((_, way)) = node_way(board, pen, e) else {
                            return;
                        };
                        let own = way.inverse() * on_board;
                        change_path(board, pen, e, |subs| {
                            let Some(at) = subs.get(knot.0).and_then(|s| s.knots.get(knot.1))
                            else {
                                return;
                            };
                            let mut to = own - at.at;
                            if mods.shift {
                                to = straight(to, 8);
                            }
                            let at = at.at;
                            if let Some(k) = subs[knot.0].knots.get_mut(knot.1) {
                                *k = Knot::smooth(at, to);
                            }
                        });
                    }
                });
                Drag::Pull { knot }
            }
            Drag::Knots { from, way, targets } => {
                let start = way * from;
                let mut to = self.settle(&targets, on_board, mods.command);
                if mods.shift {
                    to = start + straight(on_board - start, 8);
                }
                let by = way.inverse() * to - from;
                self.preview_path(|subs, knots| bend::shift(subs, knots, by));
                Drag::Knots { from, way, targets }
            }
            Drag::Handle { knot, hand, way } => {
                let mut to = way.inverse() * on_board;
                if mods.shift {
                    if let Some((node, _)) = bent_node(self) {
                        if let Some(subs) = path_subs(&node) {
                            let at = subs[knot.0].knots[knot.1].at;
                            to = at + straight(to - at, 8);
                        }
                    }
                }
                self.preview_path(|subs, _| bend::pull(subs, knot, hand, to, mods.alt));
                Drag::Handle { knot, hand, way }
            }
            Drag::Side { knot, t, way } => {
                let to = way.inverse() * on_board;
                self.preview_path(|subs, _| bend::bend(subs, knot, t, to));
                Drag::Side { knot, t, way }
            }
            Drag::Round { way } => {
                let own = way.inverse() * on_board;
                self.session.preview(|d, v, _| {
                    if let Some(board) = d.board_mut(v.board) {
                        for &id in &v.chosen {
                            board.change(id, |n| {
                                if let Body::Shape(Shape::Rect { rect, radii, .. }) = &mut n.body {
                                    let most = rect.width().min(rect.height()) / 2.0;
                                    let in_ = f64::midpoint(own.x - rect.x0, own.y - rect.y0);
                                    let r = in_.clamp(0.0, most);
                                    *radii = [rounded(r, most); 4];
                                }
                            });
                        }
                    }
                });
                Drag::Round { way }
            }
            Drag::Ramp { end, way } => {
                let own = way.inverse() * on_board;
                self.pull_ramp(end, own, mods);
                Drag::Ramp { end, way }
            }
        }
    }

    fn preview_path(&mut self, change: impl FnOnce(&mut Vec<Sub>, &[KnotAt])) {
        self.session.preview(|d, v, e| {
            let id = v.bent;
            if let Some(board) = d.board_mut(v.board) {
                change_path(board, id, e, |subs| change(subs, &v.knots));
            }
        });
    }

    fn move_by(&mut self, way: Vec2, bounds: Rect, targets: &Targets, mods: Mods) {
        let mut way = way;
        if mods.shift {
            way = straight(way, 4);
        }
        let mut snap = Snap::default();
        if !mods.command {
            // Held to a direction it only settles along it.
            let across = [!mods.shift || way.x.abs() > 0.0; 3];
            let down = [!mods.shift || way.y.abs() > 0.0; 3];
            snap = targets.settle(bounds + way, [across, down], self.slack());
        }
        way += snap.by;
        self.guides = snap.guides;
        let copy = mods.alt;
        self.session.preview(|d, v, e| {
            if copy {
                let made = ops::duplicate(d, v.board, &v.chosen, way, e);
                v.choose(made);
            } else if let Some(board) = d.board_mut(v.board) {
                ops::shift(board, &v.chosen, way, e);
            }
        });
    }

    fn size_to(
        &mut self,
        at: Point,
        (x, y): (i8, i8),
        frame: Rect,
        way: Affine,
        targets: &Targets,
        mods: Mods,
    ) {
        let plain = {
            let [xx, yx, xy, yy, ..] = way.as_coeffs();
            yx.abs() < 1e-9 && xy.abs() < 1e-9 && xx > 0.0 && yy > 0.0
        };
        let mut at = at;
        if plain && !mods.command {
            let own = [[x != 0, false, false], [y != 0, false, false]];
            let snap = targets.settle(Rect::from_points(at, at), own, self.slack());
            at += snap.by;
            self.guides = snap.guides;
        } else {
            self.guides.clear();
        }
        let own = way.inverse() * at;
        let (sx, sy) = (f64::from(x), f64::from(y));
        let middle = mods.alt;
        // The point that stays: the other side, or the middle.
        let held = if middle {
            frame.center()
        } else {
            grip_at(frame, (-x, -y))
        };
        let grip = grip_at(frame, (x, y));
        let ratio = |own: f64, held: f64, grip: f64| {
            if (grip - held).abs() < 1e-9 {
                1.0
            } else {
                (own - held) / (grip - held)
            }
        };
        let mut kx = if sx == 0.0 {
            1.0
        } else {
            ratio(own.x, held.x, grip.x)
        };
        let mut ky = if sy == 0.0 {
            1.0
        } else {
            ratio(own.y, held.y, grip.y)
        };
        // Letters and round things have one size, so they keep their form.
        let one = self.one();
        let even = mods.shift
            || matches!(
                one.as_ref().and_then(|n| n.shape()),
                Some(
                    Shape::Text(_) | Shape::Ngon { .. } | Shape::Lobes { .. } | Shape::Tear { .. }
                )
            );
        if even {
            let k = if sx == 0.0 {
                ky
            } else if sy == 0.0 || kx.abs() > ky.abs() {
                kx
            } else {
                ky
            };
            (kx, ky) = (k.abs() * kx.signum(), k.abs() * ky.signum());
            if sx == 0.0 {
                kx = k.abs();
            }
            if sy == 0.0 {
                ky = k.abs();
            }
        }
        let least = |k: f64, long: f64| {
            // Never to nothing, which has no way back.
            if long > 0.0 && (k * long).abs() < 1e-3 {
                1e-3 / long * if k < 0.0 { -1.0 } else { 1.0 }
            } else {
                k
            }
        };
        let (kx, ky) = (least(kx, frame.width()), least(ky, frame.height()));
        let held = if sx == 0.0 || sy == 0.0 {
            // The side that is not dragged grows from its middle when it does.
            Point::new(
                if sx == 0.0 { frame.center().x } else { held.x },
                if sy == 0.0 { frame.center().y } else { held.y },
            )
        } else {
            held
        };
        let own = Affine::translate(held.to_vec2())
            * Affine::scale_non_uniform(kx, ky)
            * Affine::translate(-held.to_vec2());
        let by = way * own * way.inverse();
        self.session.preview(|d, v, e| {
            if let Some(board) = d.board_mut(v.board) {
                ops::map(board, &v.chosen, by, false, e);
            }
        });
    }

    fn pull_ramp(&mut self, end: bool, own: Point, mods: Mods) {
        use estela_core::paint::Sweep;
        self.session.preview(|d, v, _| {
            let Some(board) = d.board_mut(v.board) else {
                return;
            };
            for &id in &v.chosen {
                board.change(id, |n| {
                    let Some(area) = n.shape().map(Shape::path_bounds) else {
                        return;
                    };
                    let Paint::Gradient(g) = &mut n.fill else {
                        return;
                    };
                    let share = Vec2::new(
                        (own.x - area.x0) / area.width().max(1e-9),
                        (own.y - area.y0) / area.height().max(1e-9),
                    );
                    let c = area.center();
                    let step = if mods.shift { 45.0 } else { 1.0 };
                    let turned = |v: Vec2| (v.atan2().to_degrees() / step).round() * step;
                    match g.sweep {
                        Sweep::Linear => {
                            let from = Vec2::new(share.x - 0.5, share.y - 0.5);
                            g.angle = turned(if end { from } else { -from });
                        }
                        Sweep::Radial if end => {
                            let long = area.width().max(area.height()) / 2.0;
                            let at = Point::new(
                                area.x0 + g.center.0 * area.width(),
                                area.y0 + g.center.1 * area.height(),
                            );
                            let r = own.distance(at) / long.max(1e-9);
                            g.radius = (r.max(0.01) * 100.0).round() / 100.0;
                        }
                        Sweep::Conic if end => {
                            let at = Vec2::new(share.x - g.center.0, share.y - g.center.1);
                            g.angle = turned(at);
                        }
                        Sweep::Radial | Sweep::Conic => {
                            let near = own.distance(c) < area.width().max(area.height()) * 0.03;
                            g.center = if near && !mods.command {
                                (0.5, 0.5)
                            } else {
                                (
                                    (share.x * 100.0).round() / 100.0,
                                    (share.y * 100.0).round() / 100.0,
                                )
                            };
                        }
                        Sweep::Along => {}
                    }
                });
            }
        });
    }

    #[allow(clippy::too_many_lines, reason = "one arm for each shape")]
    fn draw_shape(&mut self, from: Point, to: Point, mods: Mods) {
        let tool = self.tool;
        let line = (tool == Tool::Line).then(|| self.line_look());
        let default_look;
        let look = if self.look.fill.is_some() || self.look.stroke.is_some() {
            &self.look
        } else {
            default_look = crate::studio::Look::default();
            &default_look
        };
        let mut way = to - from;
        if tool == Tool::Line {
            if mods.shift {
                way = straight(way, 8);
            }
        } else if mods.shift || !matches!(tool, Tool::Rect | Tool::Ellipse) {
            let side = way.x.abs().max(way.y.abs());
            let sign = |v: f64| if v < 0.0 { -side } else { side };
            way = Vec2::new(sign(way.x), sign(way.y));
        }
        let start = if mods.alt { from - way } else { from };
        let area = Rect::from_points(start, from + way);
        let center = area.center();
        let radius = area.width() / 2.0;
        let (name, shape) = match tool {
            Tool::Line => (
                "Line",
                Shape::Path {
                    subs: vec![Sub {
                        knots: vec![Knot::corner(start), Knot::corner(from + way)],
                        closed: false,
                    }],
                    winding: Winding::NonZero,
                },
            ),
            Tool::Ellipse => (
                if (area.width() - area.height()).abs() < 1e-6 {
                    "Circle"
                } else {
                    "Ellipse"
                },
                Shape::Ellipse {
                    center,
                    radii: Vec2::new(radius, area.height() / 2.0),
                    start: -90.0,
                    sweep: 360.0,
                    hole: 0.0,
                },
            ),
            Tool::Ngon => (
                "Polygon",
                Shape::Ngon {
                    center,
                    radius,
                    n: 6,
                    corner: 0.0,
                    inner: 1.0,
                    notch: 0.0,
                },
            ),
            Tool::Star => (
                "Star",
                Shape::Ngon {
                    center,
                    radius,
                    n: 5,
                    corner: 0.0,
                    inner: 0.5,
                    notch: 0.0,
                },
            ),
            Tool::Lobes => (
                "Lobes",
                Shape::Lobes {
                    center,
                    radius,
                    n: 5,
                    depth: 0.1,
                },
            ),
            Tool::Drop => (
                "Drop",
                Shape::Tear {
                    center,
                    radius,
                    tip: 0.12,
                },
            ),
            _ => (
                "Rectangle",
                Shape::Rect {
                    rect: area,
                    radii: [0.0; 4],
                    smooth: 0.0,
                },
            ),
        };
        self.session.preview(|d, v, _| {
            let icon = d.board(v.board).is_some_and(|b| b.icon);
            let made = put(d, v.board, v.inside, |id| {
                let mut node = Node::new(id, name, Body::Shape(shape));
                if let Some(line) = line {
                    node.stroke = Some(line);
                } else if tool == Tool::Drop && icon {
                    // The part of an icon that takes a light.
                    node.role = Role::Drop;
                    node.fill = Paint::Flat(Ink::Named("azure".into(), 255));
                } else {
                    node.fill = look.fill.duplicate();
                    node.stroke = look.stroke.as_ref().map(Stroke::duplicate);
                }
                node
            });
            v.choose(made.into_iter().collect());
        });
    }

    /// The hand let go.
    pub fn release(&mut self, _at: Point, mods: Mods) {
        let drag = std::mem::take(&mut self.drag);
        self.guides.clear();
        match drag {
            Drag::Move { moving, tapped, .. } => {
                if moving {
                    self.session.commit(if mods.alt { "Copy" } else { "Move" });
                } else if let Some(id) = tapped.filter(|_| !mods.shift) {
                    // A press on one of several, with no move, chooses that one.
                    self.session.look(|v, _| v.choose(vec![id]));
                }
            }
            // Not before: a press takes the keyboard to the sheet.
            Drag::Write { text } => self.writing = text,
            Drag::Size { .. } => self.session.commit("Resize"),
            Drag::Turn { .. } => self.session.commit("Turn"),
            Drag::Draw { from, moving, .. } => {
                if moving {
                    self.session.commit("Draw");
                } else {
                    // A press with no drag draws one of a usual size.
                    let side = self
                        .session
                        .board()
                        .map_or(100.0, |b| (b.width.min(b.height) / 4.0).round().max(1.0));
                    let half = Vec2::new(side, side) / 2.0;
                    let flat = Vec2::new(half.x, 0.0);
                    let half = if self.tool == Tool::Line { flat } else { half };
                    self.draw_shape(from - half, from + half, Mods::default());
                    self.session.commit("Draw");
                }
                self.tool = Tool::Select;
            }
            Drag::Pencil { points } => self.end_pencil(&points),
            Drag::Pull { knot } => {
                // The handles are part of the knot that was just put.
                self.session.commit("Draw");
                let closed = self
                    .session
                    .board()
                    .and_then(|b| b.node(self.pen))
                    .and_then(|n| n.shape())
                    .is_some_and(|s| !s.is_open());
                if closed && knot.1 == 0 {
                    self.pen = 0;
                    self.tool = Tool::Select;
                    self.session.look(|v, _| {
                        let ids = std::mem::take(&mut v.chosen);
                        v.choose(ids);
                    });
                }
            }
            Drag::Knots { .. } => self.session.commit("Move the knots"),
            Drag::Handle { .. } | Drag::Side { .. } => self.session.commit("Bend"),
            Drag::Round { .. } => self.session.commit("Round the corners"),
            Drag::Ramp { .. } => self.session.commit("Change the gradient"),
            Drag::Trace { .. } => self.session.commit("Move the picture"),
            Drag::Marquee { .. } | Drag::Pan { .. } | Drag::None => {}
        }
    }

    /// What the hand drew becomes a few curves.
    fn end_pencil(&mut self, points: &[Point]) {
        let long: f64 = points.windows(2).map(|p| p[0].distance(p[1])).sum();
        if points.len() < 3 || long * self.camera.zoom < 4.0 {
            return;
        }
        // Within two pixels of the hand, which does not go straighter than that.
        let slack = 2.0 / self.camera.zoom;
        let closes = points[0].distance(points[points.len() - 1]) * self.camera.zoom < 12.0
            && long * self.camera.zoom > 60.0;
        let mut path = kurbo::BezPath::new();
        if closes {
            geom::fit_closed(&points[..points.len() - 1], slack, &mut path);
        } else {
            path = geom::fit_open(points, slack);
        }
        let subs = Sub::all_of(&path);
        let (stroke, fill) = (self.line_look(), self.look.fill.duplicate());
        let only_fill = closes && self.look.stroke.is_none() && fill.is_some();
        self.session.edit("Draw by hand", "", |d, v, _| {
            let made = put(d, v.board, v.inside, |id| {
                let mut node = Node::new(
                    id,
                    "Drawing",
                    Body::Shape(Shape::Path {
                        subs,
                        winding: Winding::NonZero,
                    }),
                );
                if only_fill {
                    node.fill = fill;
                } else {
                    node.stroke = Some(stroke);
                }
                node
            });
            v.choose(made.into_iter().collect());
        });
    }

    /// Escape: lets go of what is dragged, ends the line of the pen, leaves the path,
    /// the group and at last what is chosen.
    pub fn escape(&mut self) {
        self.guides.clear();
        if self.writing != 0 {
            self.end_writing();
            return;
        }
        if !matches!(self.drag, Drag::None) {
            self.drag = Drag::None;
            self.session.cancel();
            return;
        }
        if self.pen != 0 {
            self.end_pen();
            return;
        }
        if self.shown_at.is_some() || self.playing.is_some() {
            self.still();
            return;
        }
        if self.tool != Tool::Select {
            self.tool = Tool::Select;
            self.session.look(|v, _| {
                let ids = std::mem::take(&mut v.chosen);
                v.choose(ids);
            });
            return;
        }
        self.session.look(|v, d| {
            if v.chosen.is_empty() || v.chosen == [v.inside] {
                let up = d
                    .board(v.board)
                    .and_then(|b| b.above(v.inside).last().copied());
                v.inside = up.unwrap_or(0);
                v.choose(Vec::new());
            } else if v.inside != 0 {
                let group = v.inside;
                let up = d
                    .board(v.board)
                    .and_then(|b| b.above(group).last().copied());
                v.inside = up.unwrap_or(0);
                v.choose(vec![group]);
            } else {
                v.choose(Vec::new());
            }
        });
    }

    /// Ends the line of the pen where it is. One of a single knot is no line.
    pub fn end_pen(&mut self) {
        let pen = std::mem::take(&mut self.pen);
        let alone = self
            .session
            .board()
            .and_then(|b| b.node(pen))
            .and_then(|n| n.shape())
            .is_some_and(
                |s| matches!(s, Shape::Path { subs, .. } if subs.iter().all(|s| s.knots.len() < 2)),
            );
        if alone {
            self.session.undo();
        } else {
            self.session.look(|v, _| {
                let ids = std::mem::take(&mut v.chosen);
                v.choose(ids);
            });
        }
    }

    /// Puts another tool in hand.
    pub fn take(&mut self, tool: Tool) {
        self.end_writing();
        if self.pen != 0 && tool != Tool::Pen {
            self.end_pen();
        }
        self.tool = tool;
        self.hover = 0;
        if tool == Tool::Bend {
            // What is chosen is what is worked on.
            let one = self.one();
            let path = one.filter(|n| matches!(n.shape(), Some(Shape::Path { .. })));
            self.session.look(|v, _| {
                v.bent = path.map_or(0, |n| n.id);
                v.knots.clear();
            });
        } else if tool != Tool::Pen {
            self.session.look(|v, _| {
                v.bent = 0;
                v.knots.clear();
            });
        }
    }
}

/// A radius as a hand means it: whole numbers when there is room for them.
fn rounded(r: f64, most: f64) -> f64 {
    if most > 20.0 {
        r.round()
    } else {
        (r * 20.0).round() / 20.0
    }
}

/// Where on the side that starts at `knot` a point is, for whoever tests it.
#[must_use]
pub fn on_side(subs: &[Sub], (s, k): KnotAt, t: f64) -> Option<Point> {
    Some(subs.get(s)?.side(k)?.eval(t))
}
