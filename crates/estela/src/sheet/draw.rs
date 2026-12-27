//! The picture of the sheet: the board, what is on it, and over it what a hand can take.

use std::sync::Arc;

use byard_core::frame::{
    CANVAS_CAP_BUTT, CANVAS_SHAPE_CIRCLE, CANVAS_SHAPE_LINE, CANVAS_SHAPE_RECT, CanvasFill,
    CanvasShape, RenderFrame, TextLine, Transform,
};
use byard_core::text::TypeSpacing;
use estela_core::doc::{Board, Id};
use estela_core::eval::Evaluator;
use estela_core::geom::Winding;
use estela_core::ops;
use estela_core::paint::{Ink, Paint, Rgba, Stroke};
use estela_core::shape::{Shape, Sub};
use estela_core::snap::Guide;
use kurbo::{Affine, BezPath, Circle, Line, Point, Rect, Shape as _};

use super::mesh::{Meshes, fill, line, linear, ramp};
use super::tools::{Drag, GRIPS, Tool, bent_node, grip_at, path_subs, ramp_ends, round_at};
use crate::icons::Shown;
use crate::studio::Inner;

/// The colours of the window, which what is drawn over the board is in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tones {
    /// What is chosen.
    pub accent: Rgba,
    /// What things settle on.
    pub guide: Rgba,
    /// Words over the board.
    pub ink: Rgba,
}

#[allow(clippy::cast_possible_truncation, reason = "places on a screen")]
const fn f(v: f64) -> f32 {
    v as f32
}

fn faded(c: Rgba, much: f64) -> Rgba {
    c.faded(much * f64::from(c.a) / 255.0)
}

struct Pen<'a> {
    frame: &'a mut RenderFrame,
    /// Whether it draws over the drawing. All of a frame's paths are painted after its
    /// shapes, so what goes over them has to be paths too.
    over: bool,
}

impl Pen<'_> {
    /// The inside and the edge of `shape`, as paths.
    fn shape(&mut self, shape: &impl kurbo::Shape, inside: Rgba, edge: Rgba, width: f64) {
        let path = shape.to_path(0.05);
        if inside.a > 0 {
            self.filled(&path, inside);
        }
        if edge.a > 0 && width > 0.0 {
            self.path(&path, edge, width);
        }
    }

    fn line(&mut self, l: Line, color: Rgba, width: f64, dash: [f32; 2]) {
        if self.over {
            let (path, [on, off]) = (l.to_path(0.1), dash.map(f64::from));
            let path = estela_core::eval::dashes(&path, (on, off), 0.0);
            return self.path(&path, color, width);
        }
        self.frame.push_canvas_shape(CanvasShape {
            kind: CANVAS_SHAPE_LINE,
            params: [
                f(l.p0.x),
                f(l.p0.y),
                f(l.p1.x),
                f(l.p1.y),
                0.0,
                0.0,
                0.0,
                0.0,
            ],
            stroke_color: linear(color),
            stroke_width: f(width),
            cap: CANVAS_CAP_BUTT,
            dash,
            dirty: true,
            ..CanvasShape::default()
        });
    }

    fn rect(&mut self, r: Rect, radius: f64, inside: Rgba, edge: Rgba, width: f64) {
        if self.over {
            return self.shape(&r.to_rounded_rect(radius), inside, edge, width);
        }
        self.frame.push_canvas_shape(CanvasShape {
            kind: CANVAS_SHAPE_RECT,
            params: [
                f(r.x0),
                f(r.y0),
                f(r.width()),
                f(r.height()),
                f(radius),
                0.0,
                0.0,
                0.0,
            ],
            fill_color: linear(inside),
            stroke_color: linear(edge),
            stroke_width: f(width),
            dirty: true,
            ..CanvasShape::default()
        });
    }

    fn dot(&mut self, at: Point, radius: f64, inside: Rgba, edge: Rgba, width: f64) {
        if self.over {
            return self.shape(&Circle::new(at, radius), inside, edge, width);
        }
        self.frame.push_canvas_shape(CanvasShape {
            kind: CANVAS_SHAPE_CIRCLE,
            params: [f(at.x), f(at.y), f(radius), 0.0, 0.0, 0.0, 0.0, 0.0],
            fill_color: linear(inside),
            stroke_color: linear(edge),
            stroke_width: f(width),
            dirty: true,
            ..CanvasShape::default()
        });
    }

    fn path(&mut self, path: &BezPath, color: Rgba, width: f64) {
        let stroke = Stroke::new(Ink::Own(color), width);
        let area = estela_core::geom::bounds(path).unwrap_or(Rect::ZERO);
        self.mesh(line(path, &stroke, 0.2, area), color);
    }

    fn filled(&mut self, path: &BezPath, color: Rgba) {
        let area = estela_core::geom::bounds(path).unwrap_or(Rect::ZERO);
        self.mesh(fill(path, Winding::NonZero, 0.15, area), color);
    }

    fn mesh(&mut self, mesh: Arc<byard_core::frame::FillMesh>, color: Rgba) {
        if mesh.indices.is_empty() {
            return;
        }
        self.frame.push_fill(CanvasFill {
            mesh,
            color: linear(color),
            gradient: None,
            transform: Transform::IDENTITY,
            opacity: 1.0,
            dirty: true,
        });
    }

    fn says(&mut self, at: Point, text: String, color: Rgba, family: Option<&Arc<str>>) {
        self.frame.push_text(TextLine {
            x: f(at.x),
            y: f(at.y),
            text,
            font_size: 11.0,
            weight: 500,
            family: family.map(Arc::clone),
            variations: None,
            spacing: TypeSpacing::default(),
            color: linear(color),
            align: byard_core::frame::TextAlign::default(),
            max_lines: 0,
            ellipsis: false,
            dirty: true,
        });
    }
}

/// Everything the sheet shows now. `under` is the part of the board that has a picture to
/// trace under it, which shows through as much as it is to be seen.
pub fn frame(
    inner: &mut Inner,
    meshes: &mut Meshes,
    tones: &Tones,
    icon: Option<&Shown>,
    family: Option<&Arc<str>>,
    under: Option<Rect>,
) -> RenderFrame {
    let mut out = RenderFrame::new();
    meshes.begin();
    let Some(board) = inner.seen() else {
        return out;
    };
    let way = inner.camera.way();
    let area = way.transform_rect_bbox(Rect::new(0.0, 0.0, board.width, board.height));
    ground(&mut out, inner, &board, area, tones, under);
    let document = Arc::clone(inner.session.document());
    let dark = inner.looks.dark;
    let color = |ink: &Ink| document.color(ink, dark);
    if inner.looks.wires {
        wires(&mut out, inner, &board, way, tones);
    } else if let (true, Some(icon)) = (board.icon, icon) {
        draw_icon(&mut out, inner, &board, way, icon, tones);
    } else {
        for pieces in inner.session.evaluator().board(&board) {
            meshes.draw(&mut out, &pieces, way, &color);
        }
    }
    let playing = inner.playing.is_some();
    let mut pen = Pen {
        frame: &mut out,
        over: true,
    };
    if !playing {
        over(&mut pen, inner, &board, way, tones, family);
    }
    out
}

/// The colour of `board` where it is plain.
#[must_use]
pub fn paper(inner: &Inner, board: &Board) -> Rgba {
    match &board.ground {
        Paint::Flat(ink) => inner.session.document().color(ink, inner.looks.dark),
        _ if inner.looks.dark => Rgba::rgb(0x0E, 0x12, 0x18),
        _ => Rgba::rgb(0xFF, 0xFF, 0xFF),
    }
}

/// Paints the parts of `board` that are in `path` with its ground.
fn lay(out: &mut RenderFrame, inner: &Inner, board: &Board, path: &BezPath, opacity: f64) {
    let whole = Rect::new(0.0, 0.0, board.width, board.height);
    let mesh = fill(path, Winding::EvenOdd, 0.15, whole);
    if mesh.indices.is_empty() || opacity <= 0.0 {
        return;
    }
    let document = inner.session.document();
    let gradient = match &board.ground {
        Paint::Gradient(g) => Some(ramp(g, &|ink| document.color(ink, inner.looks.dark))),
        _ => None,
    };
    let [zoom, _, _, _, x, y] = inner.camera.way().as_coeffs();
    out.push_fill(CanvasFill {
        mesh,
        color: linear(paper(inner, board)),
        gradient,
        transform: Transform {
            translate: [f(x), f(y)],
            scale: [f(zoom); 2],
            ..Transform::IDENTITY
        },
        opacity: f(opacity),
        dirty: true,
    });
}

/// The board itself, with its grid. Over the part that is `under`, it is a veil on the
/// picture there: the less of that is to be seen, the more of the ground.
fn ground(
    out: &mut RenderFrame,
    inner: &Inner,
    board: &Board,
    area: Rect,
    tones: &Tones,
    under: Option<Rect>,
) {
    let none = Rgba::BLACK.faded(0.0);
    let whole = Rect::new(0.0, 0.0, board.width, board.height).to_path(0.1);
    let mut plain = Pen {
        frame: &mut *out,
        over: false,
    };
    if let (Some(place), Some(trace)) = (under, &board.trace) {
        let place = place.to_path(0.1);
        let mut around = whole;
        around.extend(&place);
        lay(out, inner, board, &around, 1.0);
        lay(out, inner, board, &place, 1.0 - trace.opacity);
    } else {
        plain.rect(area, 0.0, paper(inner, board), none, 0.0);
        if matches!(board.ground, Paint::Gradient(_)) {
            lay(out, inner, board, &whole, 1.0);
        }
    }
    if !out.fills().is_empty() {
        // What is painted next goes over it, and not only what is a path.
        out.begin_layer();
    }
    let dark = inner.looks.dark;
    let edge = faded(tones.ink, 0.14);
    let mut pen = Pen {
        frame: out,
        over: false,
    };
    grid(&mut pen, inner, board, area, dark);
    pen.rect(area.inflate(0.5, 0.5), 0.0, none, edge, 1.0);
}

fn grid(pen: &mut Pen<'_>, inner: &Inner, board: &Board, area: Rect, dark: bool) {
    let zoom = inner.camera.zoom;
    let step = if board.icon { 1.0 } else { inner.looks.step };
    if !inner.looks.grid || step * zoom < 7.0 {
        return;
    }
    let ink = if dark { Rgba::WHITE } else { Rgba::BLACK };
    let view = Rect::from_origin_size(Point::ORIGIN, inner.view);
    let seen = area.intersect(view);
    if seen.width() <= 0.0 || seen.height() <= 0.0 {
        return;
    }
    // It comes up as there is room for it.
    let near = ((step * zoom - 7.0) / 12.0).clamp(0.0, 1.0);
    let mut lines = |down: bool| {
        let (from, to, start) = if down {
            (seen.y0, seen.y1, area.y0)
        } else {
            (seen.x0, seen.x1, area.x0)
        };
        let mut i = ((from - start) / (step * zoom)).ceil();
        while start + i * step * zoom <= to + 1e-6 {
            let at = start + i * step * zoom;
            let strong = (i % 4.0).abs() < 1e-6;
            let much = if strong { 0.085 } else { 0.04 } * near;
            let l = if down {
                Line::new((seen.x0, at), (seen.x1, at))
            } else {
                Line::new((at, seen.y0), (at, seen.y1))
            };
            pen.line(l, ink.faded(much), 1.0, [0.0; 2]);
            i += 1.0;
        }
    };
    lines(false);
    lines(true);
    if board.icon {
        // The shapes a family keeps its icons to: the room round them, a circle and a
        // square that weigh the same.
        let none = ink.faded(0.0);
        let quiet = ink.faded(0.13);
        let c = area.center();
        let unit = area.width() / 24.0;
        pen.dot(c, unit * 10.0, none, quiet, 1.0);
        let square = Rect::from_center_size(c, (unit * 18.0, unit * 18.0));
        pen.rect(square, unit * 3.0, none, quiet, 1.0);
    }
}

/// An icon as an app shows it, with the lines it is made of over it.
fn draw_icon(
    out: &mut RenderFrame,
    inner: &mut Inner,
    board: &Board,
    way: Affine,
    icon: &Shown,
    tones: &Tones,
) {
    let looks = inner.looks;
    let document = Arc::clone(inner.session.document());
    let ink = document.color(&Ink::Named("ink".into(), 255), looks.dark);
    let light = document.color(&Ink::Named("azure".into(), 255), looks.dark);
    let mut pen = Pen {
        frame: out,
        over: true,
    };
    pen.filled(&(way * &icon.ink), ink);
    let drop = if looks.lit { light } else { ink };
    pen.filled(&(way * &icon.drop), drop);
    // What is worked on is seen through: its lines are what is moved.
    let zoom = inner.camera.zoom;
    if zoom < 6.0 {
        return;
    }
    let thin = if looks.dark {
        Rgba::rgb(0x2E, 0x9B, 0xFF)
    } else {
        tones.accent
    };
    for (id, pieces) in outlines(inner, board) {
        let own = inner.session.view.chosen.contains(&id);
        let color = if own { tones.accent } else { faded(thin, 0.55) };
        let width = if own { 1.5 } else { 1.0 };
        for piece in pieces.iter() {
            pen.path(&(way * &piece.path), color, width);
        }
    }
}

/// The evaluated pieces of every shape at the top of the board, with its node.
fn outlines(inner: &mut Inner, board: &Board) -> Vec<(Id, Arc<Vec<estela_core::eval::Piece>>)> {
    let tolerance = Evaluator::tolerance(board);
    let evaluator = inner.session.evaluator();
    board
        .nodes
        .iter()
        .map(|node| (node.id, evaluator.node(node, tolerance)))
        .collect()
}

fn wires(out: &mut RenderFrame, inner: &mut Inner, board: &Board, way: Affine, tones: &Tones) {
    let mut pen = Pen {
        frame: out,
        over: true,
    };
    let ink = if inner.looks.dark {
        Rgba::rgb(0xC6, 0xCE, 0xDA)
    } else {
        tones.ink
    };
    for (_, pieces) in outlines(inner, board) {
        for piece in pieces.iter() {
            pen.path(&(way * &piece.path), ink, 1.0);
        }
    }
}

/// What is over the board: what is chosen, its handles, what things settle on.
fn over(
    pen: &mut Pen<'_>,
    inner: &mut Inner,
    board: &Board,
    way: Affine,
    tones: &Tones,
    family: Option<&Arc<str>>,
) {
    let accent = tones.accent;
    let none = accent.faded(0.0);
    let dragging = !matches!(inner.drag, Drag::None);
    // What a press would choose.
    if inner.hover != 0 && !dragging && !inner.session.view.chosen.contains(&inner.hover) {
        if let Some(node) = board.node(inner.hover).map(Arc::clone) {
            let above = ops::way_to(board, inner.hover, inner.session.evaluator());
            let pieces = inner
                .session
                .evaluator()
                .node(&node, Evaluator::tolerance(board));
            for piece in pieces.iter().take(64) {
                pen.path(&(way * above * &piece.path), accent, 1.5);
            }
        }
    }
    if let Some((node, own)) = bent_node(inner) {
        if let Some(subs) = path_subs(&node) {
            knots(pen, inner, subs, way * own, tones);
        }
    } else {
        chosen(pen, inner, board, way, tones, family);
    }
    if let Drag::Marquee { from, to, .. } = inner.drag {
        let r = Rect::from_points(way * from, way * to);
        pen.rect(r, 2.0, faded(accent, 0.12), accent, 1.0);
    }
    if let Drag::Pencil { points } = &inner.drag {
        let mut path = BezPath::new();
        for (i, p) in points.iter().enumerate() {
            let p = way * *p;
            if i == 0 {
                path.move_to(p);
            } else {
                path.line_to(p);
            }
        }
        let look = inner.look.stroke.as_ref();
        let ink = look.map_or(&inner.look.fill, |s| &s.paint).first();
        let color = ink.map_or(accent, |i| {
            inner.session.document().color(i, inner.looks.dark)
        });
        let width = look.map_or(2.0 / inner.camera.zoom, |s| s.width);
        pen.path(&path, color, (width * inner.camera.zoom).max(1.0));
    }
    for guide in &inner.guides {
        match guide {
            Guide::Line(l) => {
                let l = Line::new(way * l.p0, way * l.p1);
                pen.line(l, tones.guide, 1.0, [0.0; 2]);
            }
            Guide::Gap(l) => {
                let (a, b) = (way * l.p0, way * l.p1);
                pen.line(Line::new(a, b), tones.guide, 1.0, [0.0; 2]);
                let across = (b - a).normalize();
                let side = kurbo::Vec2::new(-across.y, across.x) * 3.5;
                for p in [a, b] {
                    pen.line(Line::new(p - side, p + side), tones.guide, 1.0, [0.0; 2]);
                }
            }
        }
    }
    // The axes of what is drawn round the middle.
    if board.symmetry.is_on() {
        let c = way * board.center();
        let far = board.width.max(board.height) * inner.camera.zoom * 0.5;
        let quiet = faded(tones.guide, 0.45);
        let around = board.symmetry.around.max(1);
        for i in 0..around {
            let a = f64::from(i) / f64::from(around) * std::f64::consts::TAU
                - std::f64::consts::FRAC_PI_2;
            let to = c + kurbo::Vec2::from_angle(a) * far;
            pen.line(Line::new(c, to), quiet, 1.0, [4.0, 4.0]);
        }
        if board.symmetry.mirror && around == 1 {
            let down = c + kurbo::Vec2::new(0.0, far);
            pen.line(Line::new(c, down), quiet, 1.0, [4.0, 4.0]);
        }
        pen.dot(c, 3.0, tones.guide, none, 0.0);
    }
}

fn chosen(
    pen: &mut Pen<'_>,
    inner: &mut Inner,
    board: &Board,
    way: Affine,
    tones: &Tones,
    family: Option<&Arc<str>>,
) {
    let accent = tones.accent;
    if inner.session.view.chosen.is_empty() {
        return;
    }
    let count = inner.session.view.chosen.len();
    let first = inner.session.view.chosen[0];
    // Of several, each has its own thin line.
    if count > 1 || board.node(first).is_some_and(|n| n.shape().is_none()) {
        for i in 0..count {
            let id = inner.session.view.chosen[i];
            if let Some(r) = ops::node_bounds(board, id, inner.session.evaluator()) {
                let r = way.transform_rect_bbox(r);
                pen.rect(r, 0.0, accent.faded(0.0), faded(accent, 0.55), 1.0);
            }
        }
    }
    let Some((frame, own)) = inner.session.frame() else {
        return;
    };
    let all = way * own;
    // While it is written, a text has only the line it stands on.
    if let Some(foot) = inner.written().map(|t| t.at.y) {
        let l = Line::new((frame.x0, foot), (frame.x1, foot));
        pen.line(all * l, accent, 1.25, [0.0; 2]);
        return;
    }
    let corner = |x, y| all * grip_at(frame, (x, y));
    let ring = [corner(-1, -1), corner(1, -1), corner(1, 1), corner(-1, 1)];
    for i in 0..4 {
        let l = Line::new(ring[i], ring[(i + 1) % 4]);
        pen.line(l, accent, 1.25, [0.0; 2]);
    }
    let moving = matches!(inner.drag, Drag::Move { moving: true, .. });
    if inner.tool == Tool::Select && !moving {
        let white = Rgba::WHITE;
        let turn = {
            let [a, b, ..] = all.as_coeffs();
            b.atan2(a)
        };
        let wide = ring[0].distance(ring[1]);
        let high = ring[1].distance(ring[2]);
        for (x, y) in GRIPS {
            // Those in the middle of a side need room between the corners.
            let side = x == 0 || y == 0;
            let room = if x == 0 { wide } else { high };
            if side && room < 44.0 {
                continue;
            }
            grip(pen, all * grip_at(frame, (x, y)), turn, white, accent);
        }
        extras(pen, inner, all, tones);
    }
    // How large it is, under it.
    let size = {
        let k = |a: Point, b: Point| a.distance(b) / inner.camera.zoom;
        let n = |v: f64| estela_core::write::number(v, if board.icon { 2 } else { 1 });
        match inner.drag {
            Drag::Turn { .. } => {
                let turn = inner.one().map_or(0.0, |n| n.turn);
                format!("{}°", n(turn))
            }
            _ => format!("{} × {}", n(k(ring[0], ring[1])), n(k(ring[1], ring[2]))),
        }
    };
    let low = ring.iter().map(|p| p.y).fold(f64::MIN, f64::max);
    let middle = ring.iter().map(|p| p.x).sum::<f64>() / 4.0;
    #[allow(clippy::cast_precision_loss, reason = "a few letters")]
    let wide = size.chars().count() as f64 * 6.1 + 14.0;
    let tag = Rect::from_origin_size((middle - wide / 2.0, low + 9.0), (wide, 18.0));
    pen.rect(tag, 9.0, accent, accent.faded(0.0), 0.0);
    pen.says(
        Point::new(tag.x0 + 7.0, tag.y0 + 2.0),
        size,
        Rgba::WHITE,
        family,
    );
}

fn grip(pen: &mut Pen<'_>, at: Point, turn: f64, inside: Rgba, edge: Rgba) {
    let r = Rect::from_center_size(at, (8.0, 8.0));
    if turn.abs() < 1e-6 {
        pen.rect(r, 2.0, inside, edge, 1.25);
    } else {
        let path = Affine::rotate_about(turn, at) * r.to_rounded_rect(2.0).to_path(0.05);
        pen.filled(&path, inside);
        pen.path(&path, edge, 1.25);
    }
}

/// The handles only one kind of shape has.
fn extras(pen: &mut Pen<'_>, inner: &mut Inner, all: Affine, tones: &Tones) {
    let Some(node) = inner.one() else { return };
    let zoom = all.determinant().abs().sqrt();
    if let Some(Shape::Rect { rect, radii, .. }) = node.shape() {
        if rect.width().min(rect.height()) * zoom > 40.0 {
            let at = all * round_at(*rect, radii[0], zoom);
            pen.dot(at, 3.5, Rgba::WHITE, tones.accent, 1.25);
        }
    }
    if let (Paint::Gradient(g), Some(shape)) = (&node.fill, node.shape()) {
        if let Some((a, b)) = ramp_ends(g, shape.path_bounds()) {
            let (a, b) = (all * a, all * b);
            let dark = Rgba::BLACK.faded(0.45);
            pen.line(Line::new(a, b), dark, 3.0, [0.0; 2]);
            pen.line(Line::new(a, b), Rgba::WHITE, 1.25, [0.0; 2]);
            let document = inner.session.document();
            for (at, stop) in [(a, g.stops.first()), (b, g.stops.last())] {
                let c = stop.map_or(Rgba::WHITE, |s| document.color(&s.ink, inner.looks.dark));
                pen.dot(at, 6.5, dark, dark, 0.0);
                pen.dot(at, 5.0, c, Rgba::WHITE, 1.75);
            }
        }
    }
    if let Some(pivot) = node.pivot {
        let at = all * pivot;
        for v in [kurbo::Vec2::new(5.0, 0.0), kurbo::Vec2::new(0.0, 5.0)] {
            pen.line(Line::new(at - v, at + v), tones.accent, 1.25, [0.0; 2]);
        }
    }
}

/// The path that is worked on, with its knots.
fn knots(pen: &mut Pen<'_>, inner: &Inner, subs: &[Sub], all: Affine, tones: &Tones) {
    let accent = tones.accent;
    let mut path = BezPath::new();
    for sub in subs {
        sub.draw(&mut path);
    }
    pen.path(&(all * path), accent, 1.25);
    // Where the next side would go.
    if inner.pen != 0 {
        if let (Some(end), Some(at)) = (
            subs.last()
                .filter(|s| !s.closed)
                .and_then(|s| s.knots.last()),
            inner.pointer,
        ) {
            let mut next = BezPath::new();
            next.move_to(all * end.at);
            let to = inner.camera.way() * at;
            next.curve_to(all * (end.at + end.after), to, to);
            if matches!(inner.drag, Drag::None) {
                pen.path(&next, faded(accent, 0.6), 1.0);
            }
        }
    }
    let view = &inner.session.view;
    for (s, sub) in subs.iter().enumerate() {
        for (k, knot) in sub.knots.iter().enumerate() {
            let on = view.knots.contains(&(s, k));
            let at = all * knot.at;
            if on {
                for v in [knot.before, knot.after] {
                    if v.hypot() > 1e-9 {
                        let to = all * (knot.at + v);
                        pen.line(Line::new(at, to), faded(accent, 0.7), 1.0, [0.0; 2]);
                        pen.dot(to, 3.5, accent, Rgba::WHITE, 1.0);
                    }
                }
            }
            let (inside, edge) = if on {
                (accent, Rgba::WHITE)
            } else {
                (Rgba::WHITE, accent)
            };
            if knot.tie == estela_core::shape::Tie::Corner {
                let r = Rect::from_center_size(at, (8.0, 8.0));
                pen.rect(r, 1.5, inside, edge, 1.25);
            } else {
                pen.dot(at, 4.25, inside, edge, 1.25);
            }
        }
    }
}
