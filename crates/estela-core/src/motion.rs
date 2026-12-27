//! Poses, and the way from one to the next.
//!
//! A pose is what of a board is different from how it rests: for each node that
//! changed, all of that node but what it holds. So anything that can be set can be
//! posed, and a pose of an icon is a few lines of its file.
//!
//! Motion goes through poses in steps, each with a time and a curve, as Byard's own
//! goes from a value to the next with a spring. There are no tracks and no keys.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use kurbo::{BezPath, ParamCurve, Point, Shape as _, Vec2};

use crate::doc::{Board, Body, Id, Joint, Node};
use crate::effect::Effect;
use crate::geom;
use crate::paint::{Gradient, Ink, Paint, Stop, Stroke};
use crate::shape::{Knot, Shape, Sub, Text, Tie};

/// The pose a board rests in, which is the board itself.
pub const REST: Id = 0;

/// A curve from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ease {
    /// At one speed.
    Linear,
    /// Slow at its start.
    In,
    /// Slow at its end.
    Out,
    /// Slow at both.
    InOut,
    /// A spring, which has a time of its own.
    Spring {
        /// How hard it pulls.
        stiffness: f64,
        /// How soon it rests: 1 goes there and stops, less goes past.
        damping: f64,
    },
}

impl Ease {
    /// Its name, as byld has it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::In => "easeIn",
            Self::Out => "easeOut",
            Self::InOut => "easeInOut",
            Self::Spring { .. } => "spring",
        }
    }

    /// The one byld calls `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "linear" => Self::Linear,
            "easeIn" => Self::In,
            "easeOut" => Self::Out,
            "easeInOut" => Self::InOut,
            "spring" => Self::Spring {
                stiffness: 260.0,
                damping: 0.74,
            },
            _ => return None,
        })
    }

    /// Where it is after `ms` of a step that takes `time`.
    #[must_use]
    pub fn at(self, ms: f64, time: f64) -> f64 {
        let t = if time > 0.0 {
            (ms / time).clamp(0.0, 1.0)
        } else {
            1.0
        };
        match self {
            Self::Linear => t,
            Self::In => t * t * t,
            Self::Out => 1.0 - (1.0 - t).powi(3),
            Self::InOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (2.0 - 2.0 * t).powi(3) / 2.0
                }
            }
            Self::Spring { stiffness, damping } => spring(ms.max(0.0) / 1000.0, stiffness, damping),
        }
    }

    /// How long it takes when nobody says, in milliseconds: a spring until it is
    /// within a hundredth, and another what it is given.
    #[must_use]
    pub fn time(self, given: f64) -> f64 {
        let Self::Spring { stiffness, damping } = self else {
            return given;
        };
        let speed = stiffness.max(1.0).sqrt();
        let damping = damping.max(0.02);
        // The slowest of its two ways of dying down, and how far it starts from. The
        // two ways meet at a damping of 1, where it starts from about e squared.
        let apart = (damping * damping - 1.0).abs().sqrt();
        let (slow, most) = if damping >= 1.0 {
            (speed * (damping - apart), (damping + apart) / (2.0 * apart))
        } else {
            (speed * damping, 1.0 / apart)
        };
        let most = most.clamp(1.0, 7.4);
        ((100.0 * most).ln() / slow * 1000.0).clamp(80.0, 4000.0)
    }
}

/// Where a spring from 0 to 1 is after `t` seconds.
fn spring(t: f64, stiffness: f64, damping: f64) -> f64 {
    let w = stiffness.max(1.0).sqrt();
    let z = damping.max(0.02);
    if (z - 1.0).abs() < 1e-4 {
        1.0 - (-w * t).exp() * (1.0 + w * t)
    } else if z < 1.0 {
        let d = w * (1.0 - z * z).sqrt();
        1.0 - (-z * w * t).exp() * ((d * t).cos() + z * w / d * (d * t).sin())
    } else {
        let r = w * (z * z - 1.0).sqrt();
        let (a, b) = (-z * w + r, -z * w - r);
        1.0 - (b * (a * t).exp() - a * (b * t).exp()) / (b - a)
    }
}

/// How a board is at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pose {
    /// Which it is.
    pub id: Id,
    /// Its name.
    pub name: String,
    /// The nodes that are not as at rest, by id, each without what it holds.
    pub nodes: BTreeMap<Id, Arc<Node>>,
}

/// The way to a pose, and how long it stays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    /// The pose it goes to, or [`REST`].
    pub pose: Id,
    /// How long it takes, in milliseconds, but for a spring.
    pub time: f64,
    /// How it goes there.
    pub ease: Ease,
    /// How long it stays, in milliseconds.
    pub hold: f64,
}

impl Step {
    /// One that goes to `pose` with a spring.
    #[must_use]
    pub const fn to(pose: Id) -> Self {
        Self {
            pose,
            time: 400.0,
            ease: Ease::Spring {
                stiffness: 260.0,
                damping: 0.74,
            },
            hold: 300.0,
        }
    }

    /// How long it takes to get there.
    #[must_use]
    pub fn moves(&self) -> f64 {
        self.ease.time(self.time)
    }
}

/// The poses of a board and the way through them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Motion {
    /// Its poses, but for how it rests.
    pub poses: Vec<Pose>,
    /// Where it goes, one after the other. It starts from the last when it loops and
    /// from rest when it does not.
    pub steps: Vec<Step>,
    /// Whether it starts again.
    pub loops: bool,
}

impl Motion {
    /// The pose `id`.
    #[must_use]
    pub fn pose(&self, id: Id) -> Option<&Pose> {
        self.poses.iter().find(|p| p.id == id)
    }

    /// How much longer the last node takes than the first, as a share of a step.
    fn lag(board: &Board) -> f64 {
        let mut most = 0.0_f64;
        board.walk(|n| most = most.max(n.delay));
        most
    }

    /// How long all of it takes, in milliseconds.
    #[must_use]
    pub fn length(&self, board: &Board) -> f64 {
        let lag = 1.0 + Self::lag(board);
        self.steps.iter().map(|s| s.moves() * lag + s.hold).sum()
    }

    /// The step that goes on at `ms`, the pose it comes from and how long it has been
    /// going.
    fn going(&self, board: &Board, ms: f64) -> Option<(Id, &Step, f64)> {
        let last = self.steps.last()?;
        let whole = self.length(board);
        let ms = if self.loops && whole > 0.0 {
            ms.rem_euclid(whole)
        } else {
            ms
        };
        let lag = 1.0 + Self::lag(board);
        let mut from = if self.loops { last.pose } else { REST };
        let mut gone = 0.0;
        for step in &self.steps {
            let takes = step.moves() * lag + step.hold;
            if ms < gone + takes {
                return Some((from, step, ms - gone));
            }
            gone += takes;
            from = step.pose;
        }
        Some((from, last, whole))
    }

    /// Which step goes on at `ms`.
    #[must_use]
    pub fn step_at(&self, board: &Board, ms: f64) -> Option<usize> {
        let (_, step, _) = self.going(board, ms)?;
        self.steps.iter().position(|s| std::ptr::eq(s, step))
    }
}

/// `board` as `pose` has it.
#[must_use]
pub fn posed(board: &Board, pose: Id) -> Cow<'_, Board> {
    match board.motion.pose(pose) {
        Some(p) if !p.nodes.is_empty() => between(board, REST, pose, |_| 1.0),
        _ => Cow::Borrowed(board),
    }
}

/// `board` at `ms` of its motion.
#[must_use]
pub fn at(board: &Board, ms: f64) -> Cow<'_, Board> {
    let Some((from, step, gone)) = board.motion.going(board, ms) else {
        return Cow::Borrowed(board);
    };
    let moves = step.moves();
    between(board, from, step.pose, |delay| {
        step.ease.at(gone - delay * moves, step.time)
    })
}

fn copy_sub(sub: &Sub) -> Sub {
    Sub {
        knots: Vec::from(sub.knots.as_slice()),
        closed: sub.closed,
    }
}

fn copy_text(text: &Text) -> Text {
    Text {
        at: text.at,
        text: crate::paint::copy_text(&text.text),
        size: text.size,
        weight: text.weight,
        face: text.face,
        align: text.align,
    }
}

fn copy_shape(shape: &Shape) -> Shape {
    match shape {
        Shape::Rect {
            rect,
            radii,
            smooth,
        } => Shape::Rect {
            rect: *rect,
            radii: *radii,
            smooth: *smooth,
        },
        Shape::Ellipse {
            center,
            radii,
            start,
            sweep,
            hole,
        } => Shape::Ellipse {
            center: *center,
            radii: *radii,
            start: *start,
            sweep: *sweep,
            hole: *hole,
        },
        Shape::Ngon {
            center,
            radius,
            n,
            corner,
            inner,
            notch,
        } => Shape::Ngon {
            center: *center,
            radius: *radius,
            n: *n,
            corner: *corner,
            inner: *inner,
            notch: *notch,
        },
        Shape::Lobes {
            center,
            radius,
            n,
            depth,
        } => Shape::Lobes {
            center: *center,
            radius: *radius,
            n: *n,
            depth: *depth,
        },
        Shape::Tear {
            center,
            radius,
            tip,
        } => Shape::Tear {
            center: *center,
            radius: *radius,
            tip: *tip,
        },
        Shape::Path { subs, winding } => Shape::Path {
            subs: subs.iter().map(copy_sub).collect(),
            winding: *winding,
        },
        Shape::Text(text) => Shape::Text(copy_text(text)),
    }
}

fn copy_body(body: &Body, keep_children: bool) -> Body {
    match body {
        Body::Shape(shape) => Body::Shape(copy_shape(shape)),
        Body::Group { nodes, joint } => Body::Group {
            nodes: if keep_children {
                nodes.iter().map(Arc::clone).collect()
            } else {
                Vec::new()
            },
            joint: *joint,
        },
    }
}

fn copy_node(node: &Node, keep_children: bool) -> Node {
    Node {
        id: node.id,
        name: crate::paint::copy_text(&node.name),
        body: copy_body(&node.body, keep_children),
        fill: node.fill.duplicate(),
        stroke: node.stroke.as_ref().map(Stroke::duplicate),
        turn: node.turn,
        scale: node.scale,
        pivot: node.pivot,
        opacity: node.opacity,
        glow: node.glow,
        effects: Vec::from(node.effects.as_slice()),
        role: node.role,
        delay: node.delay,
        hidden: node.hidden,
        locked: node.locked,
    }
}

fn copy_board(board: &Board) -> Board {
    Board {
        id: board.id,
        name: crate::paint::copy_text(&board.name),
        group: crate::paint::copy_text(&board.group),
        width: board.width,
        height: board.height,
        ground: board.ground.duplicate(),
        icon: board.icon,
        nodes: board.nodes.iter().map(Arc::clone).collect(),
        symmetry: board.symmetry,
        motion: Motion {
            poses: board
                .motion
                .poses
                .iter()
                .map(|p| Pose {
                    id: p.id,
                    name: crate::paint::copy_text(&p.name),
                    nodes: p.nodes.iter().map(|(&id, n)| (id, Arc::clone(n))).collect(),
                })
                .collect(),
            steps: Vec::from(board.motion.steps.as_slice()),
            loops: board.motion.loops,
        },
        trace: board.trace.as_ref().map(crate::doc::Trace::duplicate),
    }
}

/// `board` on its way from a pose to another, each node as far as `far` says of its
/// delay.
#[must_use]
pub fn between(board: &Board, from: Id, to: Id, far: impl Fn(f64) -> f64) -> Cow<'_, Board> {
    let (a, b) = (board.motion.pose(from), board.motion.pose(to));
    let none = BTreeMap::new();
    let a = a.map_or(&none, |p| &p.nodes);
    let b = b.map_or(&none, |p| &p.nodes);
    if a.is_empty() && b.is_empty() {
        return Cow::Borrowed(board);
    }
    let mut out = copy_board(board);
    for id in a.keys().chain(b.keys().filter(|id| !a.contains_key(id))) {
        let Some(rest) = board.node(*id) else {
            continue;
        };
        let (from, to) = (a.get(id).unwrap_or(rest), b.get(id).unwrap_or(rest));
        let t = far(rest.delay);
        let mixed = if Arc::ptr_eq(from, to) || t <= 0.0 {
            copy_node(from, false)
        } else if (t - 1.0).abs() < 1e-9 {
            copy_node(to, false)
        } else {
            mixed(from, to, t)
        };
        out.change(*id, |node| wear(node, mixed));
    }
    Cow::Owned(out)
}

/// Makes `node` as `pose` is, with what it holds left as it is.
pub fn wear(node: &mut Node, pose: Node) {
    let held = match &mut node.body {
        Body::Group { nodes, .. } => std::mem::take(nodes),
        Body::Shape(_) => Vec::new(),
    };
    let id = node.id;
    *node = pose;
    node.id = id;
    if let Body::Group { nodes, .. } = &mut node.body {
        *nodes = held;
    }
}

/// `node` as a pose keeps it: without what it holds.
#[must_use]
pub fn kept(node: &Node) -> Node {
    copy_node(node, false)
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn mix_point(a: Point, b: Point, t: f64) -> Point {
    a + (b - a) * t
}

fn mix_vec(a: Vec2, b: Vec2, t: f64) -> Vec2 {
    a + (b - a) * t
}

/// What is `t` of the way from `a` to `b`. A spring goes past, so `t` may be over 1.
#[must_use]
pub fn mixed(a: &Node, b: &Node, t: f64) -> Node {
    let near = if t < 0.5 { a } else { b };
    let pivot = match (a.pivot, b.pivot) {
        (Some(p), Some(q)) => Some(mix_point(p, q, t)),
        (p, q) => p.or(q),
    };
    Node {
        body: mix_body(&a.body, &b.body, t),
        fill: mix_paint(&a.fill, &b.fill, t),
        stroke: mix_stroke(a.stroke.as_ref(), b.stroke.as_ref(), t),
        turn: mix(a.turn, b.turn, t),
        scale: mix(a.scale, b.scale, t).max(0.0),
        pivot,
        opacity: mix(a.opacity, b.opacity, t).clamp(0.0, 1.0),
        glow: mix(a.glow, b.glow, t).max(0.0),
        effects: mix_effects(&a.effects, &b.effects, t),
        hidden: a.hidden && b.hidden || near.hidden && a.hidden != b.hidden,
        id: a.id,
        name: crate::paint::copy_text(&a.name),
        role: a.role,
        delay: a.delay,
        locked: a.locked,
    }
}

fn mix_effects(a: &[Effect], b: &[Effect], t: f64) -> Vec<Effect> {
    let same = a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.kind == b.kind);
    if !same {
        return if t < 0.5 { a.to_vec() } else { b.to_vec() };
    }
    let one = |(a, b): (&Effect, &Effect)| {
        let mut out = if t < 0.5 { *a } else { *b };
        for (value, (from, to)) in out.values.iter_mut().zip(a.values.iter().zip(&b.values)) {
            *value = mix(*from, *to, t);
        }
        out
    };
    a.iter().zip(b).map(one).collect()
}

fn mix_ink(a: &Ink, b: &Ink, t: f64) -> Ink {
    // Two of the palette's are mixed where the scheme is known, so what is kept is
    // the nearer one, with as much of it as there is between the two.
    match (a, b) {
        (Ink::Own(a), Ink::Own(b)) => Ink::Own(a.mixed(*b, t)),
        (a, b) => {
            let near = if t < 0.5 { a } else { b };
            near.at_alpha(mix(a.alpha(), b.alpha(), t))
        }
    }
}

fn mix_paint(a: &Paint, b: &Paint, t: f64) -> Paint {
    // The shorter one repeats its last colour.
    fn stop_at(g: &Gradient, i: usize) -> &Stop {
        &g.stops[i.min(g.stops.len() - 1)]
    }
    let ramp = |g: &Gradient, h: &Gradient| {
        let count = g.stops.len().max(h.stops.len());
        Gradient {
            sweep: if t < 0.5 { g.sweep } else { h.sweep },
            angle: mix(g.angle, h.angle, t),
            center: (
                mix(g.center.0, h.center.0, t),
                mix(g.center.1, h.center.1, t),
            ),
            radius: mix(g.radius, h.radius, t),
            stops: (0..count)
                .map(|i| (stop_at(g, i), stop_at(h, i)))
                .map(|(a, b)| Stop {
                    at: mix(a.at, b.at, t).clamp(0.0, 1.0),
                    ink: mix_ink(&a.ink, &b.ink, t),
                })
                .collect(),
        }
    };
    let flat = |ink: &Ink, g: &Gradient| Gradient {
        sweep: g.sweep,
        angle: g.angle,
        center: g.center,
        radius: g.radius,
        stops: g
            .stops
            .iter()
            .map(|s| Stop {
                at: s.at,
                ink: ink.duplicate(),
            })
            .collect(),
    };
    match (a, b) {
        (Paint::None, Paint::None) => Paint::None,
        (Paint::Flat(a), Paint::Flat(b)) => Paint::Flat(mix_ink(a, b, t)),
        (Paint::Gradient(a), Paint::Gradient(b)) if !a.stops.is_empty() && !b.stops.is_empty() => {
            Paint::Gradient(ramp(a, b))
        }
        (Paint::Flat(a), Paint::Gradient(b)) => Paint::Gradient(ramp(&flat(a, b), b)),
        (Paint::Gradient(a), Paint::Flat(b)) => Paint::Gradient(ramp(a, &flat(b, a))),
        // One that comes or goes fades.
        (Paint::None, some) => faded(some, t),
        (some, _) => faded(some, 1.0 - t),
    }
}

fn faded(paint: &Paint, much: f64) -> Paint {
    let mut out = paint.duplicate();
    for ink in out.inks_mut() {
        *ink = ink.at_alpha(ink.alpha() * much.clamp(0.0, 1.0));
    }
    out
}

fn mix_stroke(a: Option<&Stroke>, b: Option<&Stroke>, t: f64) -> Option<Stroke> {
    let (from, to) = match (a, b) {
        (None, None) => return None,
        (Some(a), Some(b)) => (Cow::Borrowed(a), Cow::Borrowed(b)),
        // One that comes or goes grows from nothing.
        (Some(a), None) => (Cow::Borrowed(a), Cow::Owned(thin(a))),
        (None, Some(b)) => (Cow::Owned(thin(b)), Cow::Borrowed(b)),
    };
    let near = if t < 0.5 { &from } else { &to };
    let dash = match (from.dash, to.dash) {
        (Some((a, b)), Some((c, d))) => Some((mix(a, c, t).max(0.0), mix(b, d, t).max(0.0))),
        _ => near.dash,
    };
    Some(Stroke {
        paint: mix_paint(&from.paint, &to.paint, t),
        width: mix(from.width, to.width, t).max(0.0),
        cap: near.cap,
        join: near.join,
        side: near.side,
        dash,
        offset: mix(from.offset, to.offset, t),
    })
}

fn thin(stroke: &Stroke) -> Stroke {
    Stroke {
        width: 0.0,
        ..stroke.duplicate()
    }
}

fn mix_body(a: &Body, b: &Body, t: f64) -> Body {
    match (a, b) {
        (Body::Shape(a), Body::Shape(b)) => Body::Shape(mix_shape(a, b, t)),
        (
            Body::Group { nodes, joint },
            Body::Group {
                nodes: other,
                joint: to,
            },
        ) => {
            let joint = match (joint, to) {
                (Joint::Melt(a), Joint::Melt(b)) => Joint::Melt(mix(*a, *b, t).max(0.0)),
                (a, b) => *if t < 0.5 { a } else { b },
            };
            let nodes = if nodes.len() == other.len() {
                let pairs = nodes.iter().zip(other);
                pairs
                    .map(|(a, b)| {
                        if Arc::ptr_eq(a, b) {
                            Arc::clone(a)
                        } else {
                            Arc::new(mixed(a, b, t))
                        }
                    })
                    .collect()
            } else {
                Vec::clone(if t < 0.5 { nodes } else { other })
            };
            Body::Group { nodes, joint }
        }
        (a, b) => copy_body(if t < 0.5 { a } else { b }, true),
    }
}

/// How many waves or points there are on the way from `a` to `b`: a whole number.
fn mix_count(a: u32, b: u32, t: f64) -> u32 {
    if t < 0.5 { a } else { b }
}

fn mix_shape(a: &Shape, b: &Shape, t: f64) -> Shape {
    match (a, b) {
        (
            Shape::Rect {
                rect: r,
                radii: c,
                smooth: s,
            },
            Shape::Rect {
                rect: q,
                radii: d,
                smooth: u,
            },
        ) => Shape::Rect {
            rect: kurbo::Rect::new(
                mix(r.x0, q.x0, t),
                mix(r.y0, q.y0, t),
                mix(r.x1, q.x1, t),
                mix(r.y1, q.y1, t),
            ),
            radii: std::array::from_fn(|i| mix(c[i], d[i], t).max(0.0)),
            smooth: mix(*s, *u, t).clamp(0.0, 1.0),
        },
        (
            Shape::Ellipse {
                center: a,
                radii: r,
                start: s,
                sweep: w,
                hole: h,
            },
            Shape::Ellipse {
                center: b,
                radii: q,
                start: u,
                sweep: x,
                hole: i,
            },
        ) => Shape::Ellipse {
            center: mix_point(*a, *b, t),
            radii: mix_vec(*r, *q, t),
            start: mix(*s, *u, t),
            sweep: mix(*w, *x, t).clamp(-360.0, 360.0),
            hole: mix(*h, *i, t).clamp(0.0, 1.0),
        },
        (
            Shape::Ngon {
                center: a,
                radius: r,
                n,
                corner: c,
                inner: i,
                notch: h,
            },
            Shape::Ngon {
                center: b,
                radius: q,
                n: m,
                corner: d,
                inner: j,
                notch: k,
            },
        ) if n == m => Shape::Ngon {
            center: mix_point(*a, *b, t),
            radius: mix(*r, *q, t).max(0.0),
            n: *n,
            corner: mix(*c, *d, t).max(0.0),
            inner: mix(*i, *j, t).clamp(0.0, 1.0),
            notch: mix(*h, *k, t).max(0.0),
        },
        (
            Shape::Lobes {
                center: a,
                radius: r,
                n,
                depth: d,
            },
            Shape::Lobes {
                center: b,
                radius: q,
                n: m,
                depth: e,
            },
        ) => Shape::Lobes {
            center: mix_point(*a, *b, t),
            radius: mix(*r, *q, t).max(0.0),
            n: mix_count(*n, *m, t),
            // Two numbers of waves change while there are none.
            depth: if n == m {
                mix(*d, *e, t)
            } else {
                mix(*d, *e, t) * (2.0 * t - 1.0).abs()
            },
        },
        (
            Shape::Tear {
                center: a,
                radius: r,
                tip: s,
            },
            Shape::Tear {
                center: b,
                radius: q,
                tip: u,
            },
        ) => Shape::Tear {
            center: mix_point(*a, *b, t),
            radius: mix(*r, *q, t).max(0.0),
            tip: mix(*s, *u, t).clamp(0.0, 1.0),
        },
        (Shape::Text(a), Shape::Text(b)) => Shape::Text(Text {
            at: mix_point(a.at, b.at, t),
            size: mix(a.size, b.size, t).max(0.1),
            weight: mix(a.weight, b.weight, t).clamp(100.0, 900.0),
            ..copy_text(if t < 0.5 { a } else { b })
        }),
        (Shape::Text(_), _) | (_, Shape::Text(_)) => copy_shape(if t < 0.5 { a } else { b }),
        (a, b) => {
            fn shape_subs(s: &Shape) -> Cow<'_, [Sub]> {
                match s {
                    Shape::Path { subs, .. } => Cow::Borrowed(subs.as_slice()),
                    other => Cow::Owned(Sub::all_of(&other.path())),
                }
            }
            Shape::Path {
                subs: mix_subs(&shape_subs(a), &shape_subs(b), t),
                winding: if t < 0.5 { a } else { b }.winding(),
            }
        }
    }
}

fn mix_subs(a: &[Sub], b: &[Sub], t: f64) -> Vec<Sub> {
    let count = a.len().max(b.len());
    (0..count)
        .filter_map(|i| match (a.get(i), b.get(i)) {
            (Some(a), Some(b)) => {
                let (a, b) = matched(a, b);
                Some(mix_sub(&a, &b, t))
            }
            // One with no other side comes out of its middle.
            (Some(a), None) => Some(mix_sub(a, &gathered(a), t)),
            (None, Some(b)) => Some(mix_sub(&gathered(b), b, t)),
            (None, None) => None,
        })
        .collect()
}

fn mix_sub(a: &Sub, b: &Sub, t: f64) -> Sub {
    Sub {
        knots: a
            .knots
            .iter()
            .zip(&b.knots)
            .map(|(a, b)| Knot {
                at: mix_point(a.at, b.at, t),
                before: mix_vec(a.before, b.before, t),
                after: mix_vec(a.after, b.after, t),
                tie: Tie::Corner,
                round: mix(a.round, b.round, t).max(0.0),
            })
            .collect(),
        closed: if t < 0.5 { a.closed } else { b.closed },
    }
}

/// `sub` with all of its points in its middle.
#[must_use]
pub fn gathered(sub: &Sub) -> Sub {
    let mut path = BezPath::new();
    sub.draw(&mut path);
    let middle = geom::bounds(&path).map_or(Point::ZERO, |b| b.center());
    Sub {
        knots: sub.knots.iter().map(|_| Knot::corner(middle)).collect(),
        closed: sub.closed,
    }
}

/// Two lines with as many knots as each other, so that each knot of one has its own in
/// the other: where only one of them has a knot, the other gets one at the same share
/// of its length. Neither changes its form.
#[must_use]
pub fn matched(a: &Sub, b: &Sub) -> (Sub, Sub) {
    if a.closed == b.closed && a.knots.len() == b.knots.len() {
        return (copy_sub(a), copy_sub(b));
    }
    let (a, mut b) = (baked(a), baked(b));
    if a.knots.len() < 2 || b.knots.len() < 2 {
        let count = a.knots.len().max(b.knots.len());
        let padded = |s: &Sub| Sub {
            knots: (0..count)
                .filter_map(|i| s.knots.get(i).or(s.knots.last()).copied())
                .collect(),
            closed: s.closed,
        };
        return (padded(&a), padded(&b));
    }
    if a.closed && b.closed {
        face_alike(&a, &mut b);
    }
    let shares = |s: &Sub| {
        let long: Vec<f64> = (0..s.sides())
            .filter_map(|i| s.side(i))
            .map(|side| kurbo::ParamCurveArclen::arclen(&side, 1e-3))
            .collect();
        let whole = long.iter().sum::<f64>().max(1e-12);
        long.iter()
            .scan(0.0, |gone, l| {
                let at = *gone / whole;
                *gone += l;
                Some(at)
            })
            .collect::<Vec<f64>>()
    };
    let (own, other) = (shares(&a), shares(&b));
    (cut_at(&a, &own, &other), cut_at(&b, &other, &own))
}

/// Any number of lines with as many knots as each other ([`matched`]).
#[must_use]
pub fn matched_all(subs: &[Sub]) -> Vec<Sub> {
    let Some(first) = subs.first() else {
        return Vec::new();
    };
    let alike = |s: &Sub| s.closed == first.closed && s.knots.len() == first.knots.len();
    if subs.iter().all(alike) {
        return subs.to_vec();
    }
    if let [a, b] = subs {
        let (a, b) = matched(a, b);
        return vec![a, b];
    }
    // Of more than two, each has as many points at even steps.
    subs.iter()
        .map(|sub| {
            let mut path = BezPath::new();
            sub.draw(&mut path);
            let long = geom::length(&path);
            let points = geom::walk(&path, long / f64::from(EVEN));
            let count = EVEN as usize;
            let at = |i: usize| points.get(i.min(points.len().saturating_sub(1)));
            Sub {
                knots: (0..count)
                    .filter_map(|i| at(i).map(|(p, _)| Knot::corner(*p)))
                    .collect(),
                closed: first.closed,
            }
        })
        .collect()
}

/// How many points a line gets when more than two have to go into each other.
const EVEN: u32 = 72;

/// `sub` with its round corners as curves.
fn baked(sub: &Sub) -> Sub {
    if sub.knots.iter().all(|k| k.round <= 0.0) {
        return copy_sub(sub);
    }
    let mut path = BezPath::new();
    sub.draw(&mut path);
    Sub::all_of(&path).into_iter().next().unwrap_or_default()
}

/// Turns `b` round, and starts it from another of its knots, so that it goes as `a`.
fn face_alike(a: &Sub, b: &mut Sub) {
    let drawn = |s: &Sub| {
        let mut path = BezPath::new();
        s.draw(&mut path);
        path
    };
    let (pa, pb) = (drawn(a), drawn(b));
    if pa.area() * pb.area() < 0.0 {
        b.reverse();
    }
    let middle = |p: &BezPath| p.bounding_box();
    let (ba, bb) = (middle(&pa), middle(&pb));
    let place = |p: Point, r: kurbo::Rect| {
        Vec2::new(
            (p.x - r.center().x) / r.width().max(1e-9),
            (p.y - r.center().y) / r.height().max(1e-9),
        )
    };
    let start = place(a.knots[0].at, ba);
    let far = |k: &Knot| (place(k.at, bb) - start).hypot2();
    let near = (0..b.knots.len()).min_by(|&i, &j| far(&b.knots[i]).total_cmp(&far(&b.knots[j])));
    b.knots.rotate_left(near.unwrap_or(0));
}

/// `sub`, whose sides start at `own` shares of its length, with a knot too at each of
/// `other`.
fn cut_at(sub: &Sub, own: &[f64], other: &[f64]) -> Sub {
    let mut knots: Vec<Knot> = Vec::with_capacity(own.len() + other.len());
    for (i, &from) in own.iter().enumerate() {
        let to = own.get(i + 1).copied().unwrap_or(1.0);
        let Some(side) = sub.side(i) else {
            continue;
        };
        let mut start = sub.knots[i];
        if let Some(last) = knots.last() {
            start.before = last.after;
        }
        // Where the other one has a knot in this side.
        let cuts: Vec<f64> = other
            .iter()
            .filter(|&&at| at > from && at < to)
            .copied()
            .collect();
        let mut gone = 0.0;
        let long = kurbo::ParamCurveArclen::arclen(&side, 1e-3);
        let mut places: Vec<f64> = cuts
            .iter()
            .map(|at| (at - from) / (to - from).max(1e-12) * long)
            .map(|at| kurbo::ParamCurveArclen::inv_arclen(&side, at, 1e-3))
            .collect();
        places.push(1.0);
        let straight = matches!(side, kurbo::PathSeg::Line(_));
        // The handle that comes into the first knot of this side was left by the one
        // before in `carried`.
        let mut before = sub.knots[i].before;
        if let Some(carried) = knots.pop() {
            before = carried.before;
        }
        let mut now = Knot { before, ..start };
        for place in places {
            let cut = side.subsegment(gone..place).to_cubic();
            now.after = if straight {
                Vec2::ZERO
            } else {
                cut.p1 - cut.p0
            };
            knots.push(now);
            now = Knot::corner(cut.p3);
            now.before = if straight {
                Vec2::ZERO
            } else {
                cut.p2 - cut.p3
            };
            gone = place;
        }
        // It is the first knot of the next side.
        knots.push(now);
    }
    if sub.closed {
        // What the last side came into is the first knot.
        if let (Some(last), Some(first)) = (knots.pop(), knots.first_mut()) {
            first.before = last.before;
        }
    }
    Sub {
        knots,
        closed: sub.closed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{Region, Winding};
    use crate::paint::Rgba;
    use kurbo::Rect;

    fn sub(svg: &str) -> Sub {
        Sub::all_of(&BezPath::from_svg(svg).unwrap()).remove(0)
    }

    fn area(sub: &Sub) -> f64 {
        let mut path = BezPath::new();
        sub.draw(&mut path);
        Region::of(&path, Winding::NonZero, 0.005).area()
    }

    fn square(id: Id, x: f64) -> Node {
        Node {
            fill: Paint::Flat(Ink::Own(Rgba::BLACK)),
            ..Node::new(
                id,
                "Box",
                Body::Shape(Shape::Rect {
                    rect: Rect::new(x, 0.0, x + 10.0, 10.0),
                    radii: [0.0; 4],
                    smooth: 0.0,
                }),
            )
        }
    }

    #[test]
    fn a_spring_gets_there_and_stays() {
        for damping in [0.4, 1.0, 1.6] {
            let ease = Ease::Spring {
                stiffness: 200.0,
                damping,
            };
            assert!(ease.at(0.0, 0.0).abs() < 1e-9);
            let end = ease.time(0.0);
            assert!((ease.at(end, 0.0) - 1.0).abs() < 0.03, "{damping}");
            assert!((ease.at(end * 3.0, 0.0) - 1.0).abs() < 0.001, "{damping}");
        }
    }

    #[test]
    fn two_lines_get_as_many_knots_and_keep_their_form() {
        let square = sub("M0 0L10 0L10 10L0 10Z");
        let round = sub("M5 0C8 0 10 2 10 5C10 8 8 10 5 10C2 10 0 8 0 5C0 2 2 0 5 0Z");
        let star = sub("M5 0L6 4L10 5L6 6L5 10L4 6L0 5L4 4Z");
        for (a, b) in [(&square, &round), (&round, &star), (&star, &square)] {
            let (x, y) = matched(a, b);
            assert_eq!(x.knots.len(), y.knots.len());
            assert!(
                (area(&x) - area(a)).abs() < 0.05,
                "{} {}",
                area(&x),
                area(a)
            );
            assert!((area(&y) - area(b)).abs() < 0.05);
            let half = area(&mix_sub(&x, &y, 0.5));
            let (least, most) = (area(a).min(area(b)), area(a).max(area(b)));
            assert!(half > least * 0.8 && half < most * 1.1, "{half}");
        }
    }

    #[test]
    fn a_board_goes_through_its_poses_and_back() {
        let mut board = Board::new(9, "A", 100.0, 100.0);
        board.nodes.push(Arc::new(square(1, 0.0)));
        let mut far = square(1, 50.0);
        far.turn = 90.0;
        board.motion = Motion {
            poses: vec![Pose {
                id: 5,
                name: "Far".into(),
                nodes: BTreeMap::from([(1, Arc::new(far))]),
            }],
            steps: vec![
                Step {
                    ease: Ease::Linear,
                    time: 100.0,
                    hold: 50.0,
                    ..Step::to(5)
                },
                Step {
                    ease: Ease::Linear,
                    time: 100.0,
                    hold: 0.0,
                    ..Step::to(REST)
                },
            ],
            loops: true,
        };
        assert!((board.motion.length(&board) - 250.0).abs() < 1e-9);
        let x = |ms: f64| match at(&board, ms).nodes[0].shape() {
            Some(Shape::Rect { rect, .. }) => rect.x0,
            _ => f64::NAN,
        };
        assert!((x(50.0) - 25.0).abs() < 1e-9);
        assert!((x(120.0) - 50.0).abs() < 1e-9);
        assert!((x(200.0) - 25.0).abs() < 1e-9);
        assert!((x(300.0) - 25.0).abs() < 1e-9, "it starts again");
        assert_eq!(board.motion.step_at(&board, 200.0), Some(1));
        let half = at(&board, 50.0);
        assert!((half.nodes[0].turn - 45.0).abs() < 1e-9);
        assert!(matches!(posed(&board, REST), Cow::Borrowed(_)));
    }

    #[test]
    fn what_waits_starts_later_and_all_of_it_ends() {
        let mut board = Board::new(9, "A", 100.0, 100.0);
        board.nodes = vec![Arc::new(square(1, 0.0)), Arc::new(square(2, 0.0))];
        board.change(2, |n| n.delay = 0.5);
        let nodes = [1, 2].map(|id| (id, Arc::new(square(id, 40.0))));
        board.motion.poses.push(Pose {
            id: 5,
            name: "Far".into(),
            nodes: BTreeMap::from(nodes),
        });
        board.motion.steps.push(Step {
            ease: Ease::Linear,
            time: 100.0,
            hold: 0.0,
            ..Step::to(5)
        });
        let x = |ms: f64, i: usize| {
            at(&board, ms).nodes[i]
                .shape()
                .unwrap()
                .path()
                .bounding_box()
                .x0
        };
        assert!((x(50.0, 0) - 20.0).abs() < 1e-6 && x(50.0, 1).abs() < 1e-6);
        assert!((x(150.0, 1) - 40.0).abs() < 1e-6);
        assert!(
            (x(9000.0, 1) - 40.0).abs() < 1e-6,
            "it stays where it ended"
        );
    }

    #[test]
    fn a_group_keeps_what_it_holds_in_a_pose() {
        let mut board = Board::new(9, "A", 100.0, 100.0);
        let group = Node::new(
            3,
            "Group",
            Body::Group {
                nodes: vec![Arc::new(square(1, 0.0))],
                joint: Joint::None,
            },
        );
        let mut turned = kept(&group);
        turned.turn = 30.0;
        assert_eq!(turned.children(), []);
        board.nodes.push(Arc::new(group));
        board.motion.poses.push(Pose {
            id: 5,
            name: "Turned".into(),
            nodes: BTreeMap::from([(3, Arc::new(turned))]),
        });
        let seen = posed(&board, 5);
        assert_eq!(seen.nodes[0].children().len(), 1);
        assert!((seen.nodes[0].turn - 30.0).abs() < 1e-9);
    }
}
