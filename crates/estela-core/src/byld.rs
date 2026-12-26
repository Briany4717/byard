//! A board as byld: a view that draws it on a `Canvas`, with its poses to go between.
//!
//! What the shapes were made with is done here: an effect or a joint comes out as the
//! paths it makes. What moves from a pose to the next comes out as numbers that say
//! `with`, so in the app it is one more thing that follows a `var`. A shape that only
//! turns, grows, fades or goes elsewhere is moved whole, which costs the app no new
//! mesh.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use kurbo::{Affine, BezPath, Point, Rect, Vec2};

use crate::doc::{Board, Document, Id, Node};
use crate::eval::{Evaluator, Piece, along, goes_along, rings};
use crate::geom::{Cap, Join, Region, Winding};
use crate::motion::{self, Ease, REST};
use crate::paint::{Gradient, Ink, Paint, Side, Stroke, Sweep};
use crate::shape::{Shape, Sub};
use crate::write::number;

/// How a view is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// Whether its colours are the ones on a dark ground.
    pub dark: bool,
    /// Whether a colour of the palette is written as the theme's of that name, and
    /// not as its number.
    pub names: bool,
    /// How much larger it is drawn than the board is.
    pub scale: f64,
    /// Whether its poses are in it.
    pub motion: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dark: true,
            names: false,
            scale: 1.0,
            motion: true,
        }
    }
}

/// `name` as a view's: its words with a capital each, and nothing else in it.
#[must_use]
pub fn view_name(name: &str) -> String {
    let mut out = String::new();
    let mut start = true;
    for c in name.chars() {
        // What byld's names are made of.
        if c.is_ascii_alphanumeric() {
            if start {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push(c);
            }
            start = false;
        } else {
            start = true;
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert_str(0, "Drawing");
    }
    out
}

struct Writer<'a> {
    document: &'a Document,
    options: Options,
    /// The poses in the order the view counts them, rest first.
    poses: Vec<Id>,
    /// The curve to each pose, or one for all.
    curve: String,
    out: String,
    names_used: bool,
}

const PLACES: usize = 2;

impl Writer<'_> {
    /// One value for each pose as an expression.
    fn choice(&self, values: &[String], delay: f64) -> String {
        let Some(first) = values.first() else {
            return String::new();
        };
        if values.iter().all(|v| v == first) {
            return first.clone();
        }
        let mut out = String::new();
        if self.poses.len() == 2 {
            let _ = write!(out, "on ? {} : {first}", values[1]);
        } else {
            for (i, v) in values.iter().enumerate().skip(1) {
                if v != first {
                    let _ = write!(out, "pose == {i} ? {v} : ");
                }
            }
            out += first;
        }
        let _ = write!(out, " with {}", self.curve_after(delay));
        out
    }

    fn curve_after(&self, delay: f64) -> String {
        if delay < 0.5 {
            return self.curve.clone();
        }
        let open = self.curve.trim_end_matches(')');
        let comma = if open.ends_with('(') { "" } else { ", " };
        format!("{open}{comma}delay: {}ms)", number(delay, 0))
    }

    fn number(&self, values: &[f64], delay: f64) -> String {
        let all: Vec<String> = values
            .iter()
            .map(|v| number(v * self.options.scale, PLACES))
            .collect();
        self.choice(&all, delay)
    }

    fn color(&mut self, ink: &Ink) -> String {
        if let Ink::Named(name, alpha) = ink {
            if self.options.names && self.document.palette.iter().any(|s| s.name == *name) {
                self.names_used = true;
                let name = token(name);
                return if *alpha == 255 {
                    format!("t.{name}")
                } else {
                    let much = number(f64::from(*alpha) / 255.0, 3);
                    format!("t.{name}.alpha({much})")
                };
            }
        }
        self.document.color(ink, self.options.dark).byld()
    }

    fn gradient(&mut self, g: &Gradient, turned: f64) -> String {
        let stops: Vec<String> = g.stops.iter().map(|s| self.color(&s.ink)).collect();
        let at: Vec<String> = g.stops.iter().map(|s| number(s.at, 3)).collect();
        let (x, y) = (number(g.center.0, 3), number(g.center.1, 3));
        let angle = number((g.angle + turned).rem_euclid(360.0), 1);
        let way = match g.sweep {
            Sweep::Linear => format!("angle: {angle}deg, "),
            Sweep::Radial => format!(
                "kind: radial, center: ({x}, {y}), radius: {}, ",
                number(g.radius, 3)
            ),
            Sweep::Conic => format!("kind: conic, center: ({x}, {y}), start: {angle}deg, "),
            Sweep::Along => String::new(),
        };
        format!(
            "({way}stops: [{}], at: [{}])",
            stops.join(", "),
            at.join(", ")
        )
    }

    /// The arguments that fill with a paint of each pose.
    fn fill_args(&mut self, name: &str, paints: &[(&Paint, f64)], delay: f64) -> Option<String> {
        let gradients: Vec<Option<(&Gradient, f64)>> = paints
            .iter()
            .map(|(p, turned)| match p {
                Paint::Gradient(g) => Some((g, *turned)),
                _ => None,
            })
            .collect();
        if let Some(all) = gradients.iter().copied().collect::<Option<Vec<_>>>() {
            // Two of different kinds or counts don't go into each other.
            let first = all[0].0;
            let alike = |g: &Gradient| g.sweep == first.sweep && g.stops.len() == first.stops.len();
            let mut texts: Vec<String> = all.iter().map(|(g, t)| self.gradient(g, *t)).collect();
            if !all.iter().all(|(g, _)| alike(g)) {
                texts.truncate(1);
            }
            // A gradient takes a curve alone.
            return Some(format!("{name}: {}", self.choice(&texts, 0.0)));
        }
        let mut texts = Vec::with_capacity(paints.len());
        for (paint, _) in paints {
            let ink = paint.first()?;
            texts.push(self.color(ink));
        }
        let name = if name == "gradient" { "fill" } else { "stroke" };
        Some(format!("{name}: {}", self.choice(&texts, delay)))
    }

    /// One shape on a canvas: what it is in each pose.
    fn piece(&mut self, pieces: &[Piece], shape: Option<&Shape>, shift: Vec2, pad: usize) {
        let Some(first) = pieces.first() else { return };
        let delay = 0.0;
        let still = pieces.iter().all(|p| p == first);
        let opacity: Vec<String> = pieces.iter().map(|p| number(p.opacity, 3)).collect();
        let seen = if opacity.iter().all(|o| o == "1") {
            String::new()
        } else {
            format!(", opacity: {}", self.choice(&opacity, delay))
        };
        for (path, args) in self.parts(pieces, still) {
            // The word a canvas has for it, when it is the shape as it was drawn.
            let word = shape
                .filter(|_| still && path.len() == 1 && path[0] == first.path)
                .and_then(|s| self.word(s, shift));
            let pad = " ".repeat(pad);
            match word {
                Some(word) => {
                    let _ = writeln!(self.out, "{pad}{word}, {args}{seen})");
                }
                None => self.path(&path, &format!("{args}{seen}"), shift, &pad),
            }
        }
    }

    /// The paths a piece is drawn as, the ones at the back first, each with its paint.
    fn parts(&mut self, pieces: &[Piece], still: bool) -> Vec<(Vec<BezPath>, String)> {
        let first = &pieces[0];
        let tolerance = 0.02;
        let mut out = Vec::new();
        let clip = |p: &Piece, region: Region| match &p.clip {
            Some(c) => region.within(&Region::of(c, Winding::NonZero, tolerance)),
            None => region,
        };
        let paths = |make: &dyn Fn(&Piece) -> BezPath| -> Vec<BezPath> {
            if still {
                vec![make(first)]
            } else {
                pieces.iter().map(make).collect()
            }
        };
        if first.glow > 0.0 {
            let paint = if first.fill.is_some() {
                Some(&first.fill)
            } else {
                first.stroke.as_ref().map(|s| &s.paint)
            };
            if let Some(ink) = paint.and_then(Paint::first) {
                for (wide, much) in rings(first.glow) {
                    let color = self.color(&ink.at_alpha(ink.alpha() * much));
                    let ring = paths(&|p| {
                        let whole = p.region(tolerance).grown(wide / 2.0);
                        clip(p, whole).path()
                    });
                    out.push((ring, format!("fill: {color}")));
                }
            }
        }
        if first.fill.is_some() {
            let paints: Vec<(&Paint, f64)> = pieces.iter().map(|p| (&p.fill, p.turned)).collect();
            let paints = if still { &paints[..1] } else { &paints };
            if let Some(mut args) = self.fill_args("gradient", paints, 0.0) {
                let lines = first.path.elements().iter();
                let several = lines
                    .filter(|e| matches!(e, kurbo::PathEl::MoveTo(_)))
                    .count()
                    > 1;
                if several && first.winding == Winding::EvenOdd && first.clip.is_none() {
                    args += ", winding: even_odd";
                }
                let path = paths(&|p| match p.clip {
                    Some(_) => clip(p, Region::of(&p.path, p.winding, tolerance)).path(),
                    None => p.path.clone(),
                });
                out.push((path, args));
            }
        }
        let Some(stroke) = first
            .stroke
            .as_ref()
            .filter(|s| s.width > 0.0 && s.paint.is_some())
        else {
            return out;
        };
        let strokes: Vec<&Stroke> = pieces
            .iter()
            .map(|p| p.stroke.as_ref().unwrap_or(stroke))
            .collect();
        let line_of = |p: &Piece| p.stroke.clone().unwrap_or_else(|| stroke.clone());
        let ramp = matches!(&stroke.paint, Paint::Gradient(_)) && !goes_along(&stroke.paint);
        if stroke.side != Side::Center || ramp || first.clip.is_some() {
            // A canvas has no such line, and its outline is a shape as any other.
            if goes_along(&stroke.paint) {
                if let Paint::Gradient(g) = &stroke.paint {
                    let ramp = crate::paint::Ramp::new(g, Rect::ZERO, 0.0, |i| {
                        self.document.color(i, self.options.dark)
                    });
                    for (part, t) in along(&first.path, tolerance) {
                        let line = Region::stroked(
                            &part,
                            stroke.width,
                            stroke.cap,
                            stroke.join,
                            tolerance,
                        );
                        let path = clip(first, line).path();
                        out.push((vec![path], format!("fill: {}", ramp.at(t).byld())));
                    }
                }
                return out;
            }
            let paints: Vec<(&Paint, f64)> = pieces
                .iter()
                .zip(&strokes)
                .map(|(p, s)| (&s.paint, p.turned))
                .collect();
            let paints = if still { &paints[..1] } else { &paints };
            if let Some(args) = self.fill_args("gradient", paints, 0.0) {
                let path = paths(&|p| clip(p, p.line_region(&line_of(p), tolerance)).path());
                out.push((path, args));
            }
            return out;
        }
        let widths: Vec<f64> = strokes.iter().map(|s| s.width).collect();
        let widths = if still { &widths[..1] } else { &widths };
        let paints: Vec<(&Paint, f64)> = strokes.iter().map(|s| (&s.paint, 0.0)).collect();
        let paints = if still { &paints[..1] } else { &paints };
        let Some(mut args) = self.fill_args("stroke_gradient", paints, 0.0) else {
            return out;
        };
        if goes_along(&stroke.paint) {
            // The ramp takes the place of a colour, and it needs one to be a line.
            args = format!("stroke: 0xFFFFFF, {args}");
        }
        let cap = match stroke.cap {
            Cap::Round => "round",
            Cap::Butt => "butt",
            Cap::Square => "square",
        };
        let join = match stroke.join {
            Join::Round => "round",
            Join::Miter => "miter",
            Join::Bevel => "bevel",
        };
        let _ = write!(
            args,
            ", stroke_width: {}, cap: {cap}, join: {join}",
            self.number(widths, 0.0)
        );
        let path = paths(&|p| match line_of(p).dash {
            Some(dash) => crate::eval::dashes(&p.path, dash, line_of(p).offset),
            None => p.path.clone(),
        });
        out.push((path, args));
        out
    }

    fn word(&self, shape: &Shape, shift: Vec2) -> Option<String> {
        let k = self.options.scale;
        let n = |v: f64| number(v * k, PLACES);
        let (dx, dy) = (shift.x, shift.y);
        match shape {
            Shape::Rect {
                rect,
                radii,
                smooth,
            } if *smooth < 1e-6 && radii.iter().all(|r| (r - radii[0]).abs() < 1e-6) => {
                Some(format!(
                    "rect(x: {}, y: {}, w: {}, h: {}, radius: {}",
                    n(rect.x0 + dx),
                    n(rect.y0 + dy),
                    n(rect.width()),
                    n(rect.height()),
                    n(radii[0])
                ))
            }
            Shape::Ellipse {
                center,
                radii,
                sweep,
                hole,
                ..
            } if (radii.x - radii.y).abs() < 1e-6 && sweep.abs() >= 360.0 && *hole <= 0.0 => {
                Some(format!(
                    "circle(cx: {}, cy: {}, r: {}",
                    n(center.x + dx),
                    n(center.y + dy),
                    n(radii.x)
                ))
            }
            Shape::Ngon {
                center,
                radius,
                n: count,
                corner,
                inner,
                notch,
            } => Some(format!(
                "ngon(cx: {}, cy: {}, r: {}, n: {count}, corner: {}, inner: {}, notch: {}",
                n(center.x + dx),
                n(center.y + dy),
                n(*radius),
                n(*corner),
                number(*inner, 3),
                n(*notch)
            )),
            _ => None,
        }
    }

    /// A path whose numbers go from one pose's to the next.
    fn path(&mut self, paths: &[BezPath], args: &str, shift: Vec2, pad: &str) {
        let all: Vec<Vec<Sub>> = paths.iter().map(Sub::all_of).collect();
        let count = all.iter().map(Vec::len).max().unwrap_or(0);
        if count == 0 {
            return;
        }
        let _ = writeln!(self.out, "{pad}path({args}) {{");
        let mut line = String::new();
        let room = 92_usize.saturating_sub(pad.len());
        for i in 0..count {
            let own: Vec<Sub> = all
                .iter()
                .map(|subs| {
                    // One that another pose has not comes out of its own middle.
                    subs.get(i).cloned().unwrap_or_else(|| {
                        let there = all.iter().find_map(|s| s.get(i));
                        there.map_or_else(Sub::default, motion::gathered)
                    })
                })
                .collect();
            for command in self.commands(&motion::matched_all(&own), shift) {
                if !line.is_empty() && line.len() + command.len() > room {
                    let _ = writeln!(self.out, "{pad}    {}", line.trim_end());
                    line.clear();
                }
                line += &command;
                line.push(' ');
            }
        }
        let _ = writeln!(self.out, "{pad}    {}", line.trim_end());
        let _ = writeln!(self.out, "{pad}}}");
    }

    fn commands(&self, subs: &[Sub], shift: Vec2) -> Vec<String> {
        let Some(first) = subs.first() else {
            return Vec::new();
        };
        let pair = |at: &dyn Fn(&Sub) -> Point| {
            let points: Vec<Point> = subs.iter().map(|s| at(s) + shift).collect();
            let xs: Vec<f64> = points.iter().map(|p| p.x).collect();
            let ys: Vec<f64> = points.iter().map(|p| p.y).collect();
            format!("{}, {}", self.number(&xs, 0.0), self.number(&ys, 0.0))
        };
        let mut out = vec![format!("move({})", pair(&|s| s.knots[0].at))];
        let count = first.knots.len();
        for i in 0..first.sides() {
            let next = (i + 1) % count;
            let straight = subs.iter().all(|s| {
                s.knots[i].after.hypot2() < 1e-12 && s.knots[next].before.hypot2() < 1e-12
            });
            if straight {
                if next != 0 {
                    out.push(format!("line({})", pair(&|s| s.knots[next].at)));
                }
                continue;
            }
            out.push(format!(
                "cubic({}, {}, {})",
                pair(&|s| s.knots[i].at + s.knots[i].after),
                pair(&|s| s.knots[next].at + s.knots[next].before),
                pair(&|s| s.knots[next].at)
            ));
        }
        if first.closed {
            out.push("close()".into());
        }
        out
    }
}

/// `name` as a theme's token.
#[must_use]
pub fn token(name: &str) -> String {
    let view = view_name(name);
    let mut chars = view.chars();
    chars
        .next()
        .map(|c| c.to_ascii_lowercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

/// The palette as the colours of a theme, for `byard.toml`.
#[must_use]
pub fn theme(document: &Document) -> String {
    let mut out = String::new();
    for (scheme, dark) in [("light", false), ("dark", true)] {
        let _ = writeln!(out, "[theme.color.{scheme}]");
        for swatch in &document.palette {
            let c = swatch.on(dark);
            let mut key = String::new();
            for c in token(&swatch.name).chars() {
                if c.is_ascii_uppercase() {
                    key.push('_');
                }
                key.push(c.to_ascii_lowercase());
            }
            let _ = writeln!(out, "{key} = \"{c}\"");
        }
        if !dark {
            out.push('\n');
        }
    }
    out
}

fn curve(ease: Ease, time: f64) -> String {
    match ease {
        Ease::Spring { stiffness, damping } => format!(
            "anim.spring(stiffness: {}, damping_ratio: {})",
            number(stiffness, 1),
            number(damping, 3)
        ),
        other => format!("anim.{}({}ms)", other.name(), number(time, 0)),
    }
}

/// How a node at the top is in each pose, when it is moved whole.
struct Moved {
    turn: Vec<f64>,
    scale: Vec<f64>,
    opacity: Vec<f64>,
    shift: Vec<Vec2>,
    pivot: Point,
    pieces: Arc<Vec<Piece>>,
}

/// Whether what is different of a node between the poses is only where it is, how it is
/// turned, how large it is and how much of it is seen.
fn moved(nodes: &[Arc<Node>], evaluator: &mut Evaluator, tolerance: f64) -> Option<Moved> {
    let first = nodes.first()?;
    if nodes.iter().all(|n| n == first) || nodes.iter().any(|n| n.hidden) {
        return None;
    }
    // Its effects are done after it is turned, and don't turn with it.
    if nodes.iter().any(|n| n.effects.iter().any(|e| e.on)) {
        return None;
    }
    let bare = |n: &Arc<Node>| {
        let mut bare = Node::clone(n);
        (bare.turn, bare.scale, bare.opacity) = (0.0, 1.0, 1.0);
        Arc::new(bare)
    };
    let pieces = evaluator.node(&bare(first), tolerance);
    let pivot = crate::ops::pivot(first, evaluator);
    let mut shift = vec![Vec2::ZERO];
    for node in &nodes[1..] {
        let own = evaluator.node(&bare(node), tolerance);
        let at = |p: &[Piece]| {
            p.first()
                .and_then(|p| p.path.elements().first())
                .and_then(kurbo::PathEl::end_point)
        };
        let by = at(&own)? - at(&pieces)?;
        let same = own.len() == pieces.len()
            && own.iter().zip(pieces.iter()).all(|(a, b)| {
                let back = a.copied(Affine::translate(-by), 1.0);
                same_piece(&back, b)
            });
        if !same {
            return None;
        }
        // It turns about its own pivot, and the whole of it about the first's.
        let way = Affine::rotate(node.turn.to_radians()) * Affine::scale(node.scale);
        let own_pivot = crate::ops::pivot(node, evaluator);
        let [a, b, c, d, ..] = way.as_coeffs();
        let line = |v: Vec2| Vec2::new(a * v.x + c * v.y, b * v.x + d * v.y);
        // own + W(g + by - own) = pivot + W(g - pivot) + shift
        shift.push(own_pivot - pivot + line(by - (own_pivot - pivot)));
    }
    Some(Moved {
        turn: nodes.iter().map(|n| n.turn).collect(),
        scale: nodes.iter().map(|n| n.scale).collect(),
        opacity: nodes.iter().map(|n| n.opacity).collect(),
        shift,
        pivot,
        pieces,
    })
}

fn same_piece(a: &Piece, b: &Piece) -> bool {
    let near = |a: &BezPath, b: &BezPath| {
        a.elements().len() == b.elements().len()
            && a.elements().iter().zip(b.elements()).all(|(a, b)| {
                use kurbo::PathEl::{ClosePath, CurveTo, LineTo, MoveTo, QuadTo};
                let close = |a: Point, b: Point| a.distance_squared(b) < 1e-8;
                match (*a, *b) {
                    (MoveTo(a), MoveTo(b)) | (LineTo(a), LineTo(b)) => close(a, b),
                    (QuadTo(a, c), QuadTo(b, d)) => close(a, b) && close(c, d),
                    (CurveTo(a, c, e), CurveTo(b, d, f)) => {
                        close(a, b) && close(c, d) && close(e, f)
                    }
                    (ClosePath, ClosePath) => true,
                    _ => false,
                }
            })
    };
    let clips = match (&a.clip, &b.clip) {
        (None, None) => true,
        (Some(a), Some(b)) => near(a, b),
        _ => false,
    };
    clips
        && near(&a.path, &b.path)
        && a.fill == b.fill
        && a.stroke == b.stroke
        && a.winding == b.winding
        && a.opacity.to_bits() == b.opacity.to_bits()
        && a.glow.to_bits() == b.glow.to_bits()
}

/// `board` as byld.
#[must_use]
pub fn write(
    document: &Document,
    board: &Board,
    evaluator: &mut Evaluator,
    options: Options,
) -> String {
    let mut poses = vec![REST];
    if options.motion {
        poses.extend(board.motion.poses.iter().map(|p| p.id));
    }
    let step = board.motion.steps.first().copied();
    let step = step.unwrap_or_else(|| motion::Step::to(REST));
    let mut writer = Writer {
        document,
        options,
        curve: curve(step.ease, step.time),
        out: String::new(),
        names_used: false,
        poses,
    };
    let name = view_name(&board.name);
    let k = options.scale;
    let (width, height) = (number(board.width * k, 2), number(board.height * k, 2));
    let boards: Vec<Board> = writer
        .poses
        .iter()
        .map(|p| motion::posed(board, *p).into_owned())
        .collect();
    let tolerance = Evaluator::tolerance(board);
    let ground = if board.ground.is_some() {
        match &board.ground {
            Paint::Gradient(g) => format!(", gradient: {}", writer.gradient(g, 0.0)),
            other => other
                .first()
                .map(|ink| format!(", bg: {}", writer.color(ink)))
                .unwrap_or_default(),
        }
    } else {
        String::new()
    };
    // The canvas that is being drawn on, which is closed when something has to be
    // moved whole over it.
    let mut open = false;
    let mut layers = 0;
    let mut first_canvas = usize::MAX;
    for (i, node) in boards[0].nodes.iter().enumerate() {
        let own: Vec<Arc<Node>> = boards
            .iter()
            .filter_map(|b| b.nodes.get(i).cloned())
            .collect();
        let delay = node.delay * step.moves();
        if let Some(moved) = moved(&own, evaluator, tolerance) {
            if open {
                writer.out += "        }\n";
                open = false;
            }
            layers += 1;
            write_moved(&mut writer, &moved, board, delay);
            continue;
        }
        let drawn: Vec<Arc<Vec<Piece>>> =
            own.iter().map(|n| evaluator.node(n, tolerance)).collect();
        let count = drawn.iter().map(|d| d.len()).max().unwrap_or(0);
        if count == 0 {
            continue;
        }
        if !open {
            open = true;
            layers += 1;
            first_canvas = first_canvas.min(writer.out.len());
            let _ = writeln!(
                writer.out,
                "        Canvas #[width: {width}, height: {height}] {{"
            );
        }
        for j in 0..count {
            // One that another pose has not is there and is not seen.
            let some = drawn.iter().find_map(|d| d.get(j));
            let pieces: Vec<Piece> = drawn
                .iter()
                .filter_map(|d| {
                    d.get(j).cloned().or_else(|| {
                        some.map(|p| Piece {
                            opacity: 0.0,
                            ..p.clone()
                        })
                    })
                })
                .collect();
            let shape = pieces
                .first()
                .and_then(|p| board.node(p.node))
                .and_then(|n| n.shape())
                .filter(|s| pieces[0].path == s.path());
            writer.piece(&pieces, shape, Vec2::ZERO, 12);
        }
    }
    if open {
        writer.out += "        }\n";
    }
    let body = std::mem::take(&mut writer.out);
    let params = match writer.poses.len() {
        1 => String::new(),
        2 => "on: Bool = false".into(),
        _ => "pose: Int = 0".into(),
    };
    let mut out = String::new();
    let _ = writeln!(out, "View {name}({params}) {{");
    if writer.names_used {
        out += "    inject Theme as t\n\n";
    }
    if layers == 1 && first_canvas == 0 && ground.is_empty() {
        // One canvas is the view.
        for line in body.lines() {
            let _ = writeln!(out, "{}", line.strip_prefix("    ").unwrap_or(line));
        }
    } else {
        let _ = writeln!(
            out,
            "    ZStack #[width: {width}, height: {height}{ground}] {{"
        );
        out += &body;
        out += "    }\n";
    }
    out += "}\n";
    if options.motion && !board.motion.steps.is_empty() && writer.poses.len() > 1 {
        out.push('\n');
        write_loop(&mut out, board, &name, &writer.poses);
    }
    out
}

/// A canvas that is moved whole: as large as reaches all of what it draws from the
/// point it turns about, which is its middle.
fn write_moved(writer: &mut Writer<'_>, moved: &Moved, board: &Board, delay: f64) {
    let k = writer.options.scale;
    let reach = moved
        .pieces
        .iter()
        .filter_map(|p| p.reach().map(|r| r.inflate(p.glow, p.glow)))
        .reduce(|a, b| a.union(b))
        .unwrap_or(Rect::ZERO);
    let half = |a: f64, b: f64, at: f64| (at - a).max(b - at).max(0.5).ceil();
    let (hx, hy) = (
        half(reach.x0, reach.x1, moved.pivot.x),
        half(reach.y0, reach.y1, moved.pivot.y),
    );
    let corner = moved.pivot - Vec2::new(hx, hy);
    let xs: Vec<f64> = moved.shift.iter().map(|s| corner.x + s.x).collect();
    let ys: Vec<f64> = moved.shift.iter().map(|s| corner.y + s.y).collect();
    let mut attrs = format!(
        "width: {}, height: {}, origin: center",
        number(hx * 2.0 * k, 2),
        number(hy * 2.0 * k, 2)
    );
    let _ = write!(
        attrs,
        ", translate.x: {}, translate.y: {}",
        writer.number(&xs, delay),
        writer.number(&ys, delay)
    );
    let mut put = |key: &str, values: &[f64], unit: &str, was: &str| {
        let all: Vec<String> = values.iter().map(|v| number(*v, 3) + unit).collect();
        if all.iter().any(|v| v != was) {
            let _ = write!(attrs, ", {key}: {}", writer.choice(&all, delay));
        }
    };
    put("rotate", &moved.turn, "deg", "0deg");
    put("scale", &moved.scale, "", "1");
    put("opacity", &moved.opacity, "", "1");
    let _ = writeln!(writer.out, "        Box #[{attrs}] {{");
    let _ = writeln!(
        writer.out,
        "            Canvas #[width: {}, height: {}] {{",
        number(hx * 2.0 * k, 2),
        number(hy * 2.0 * k, 2)
    );
    let shift = -corner.to_vec2();
    for piece in moved.pieces.iter() {
        let shape = board
            .node(piece.node)
            .and_then(|n| n.shape())
            .filter(|s| piece.path == s.path());
        writer.piece(std::slice::from_ref(piece), shape, shift, 16);
    }
    writer.out += "            }\n        }\n";
}

/// The view that goes through the poses on its own.
fn write_loop(out: &mut String, board: &Board, name: &str, poses: &[Id]) {
    let motion = &board.motion;
    let index = |id: Id| poses.iter().position(|p| *p == id).unwrap_or(0);
    let _ = writeln!(out, "View {name}Motion() {{\n    var step = 0\n");
    let _ = writeln!(out, "    ZStack {{");
    let count = motion.steps.len();
    let mut lag = 0.0_f64;
    board.walk(|n| lag = lag.max(n.delay));
    // It starts from where the first step comes from, so there is one more of them.
    let after: BTreeMap<usize, usize> = (0..=count)
        .filter_map(|i| match i {
            i if i < count => Some((i, i + 1)),
            i if motion.loops => Some((i, 1)),
            _ => None,
        })
        .collect();
    for (from, to) in &after {
        let wait = match from.checked_sub(1).and_then(|i| motion.steps.get(i)) {
            Some(step) => step.moves() * (1.0 + lag) + step.hold,
            None => 16.0,
        };
        let _ = writeln!(
            out,
            "        when step == {from} {{ after {}ms => step = {to} }}",
            number(wait.max(16.0), 0)
        );
    }
    let start = if motion.loops {
        motion.steps.last().map_or(REST, |s| s.pose)
    } else {
        REST
    };
    let at = |i: usize| {
        let step = i.checked_sub(1).and_then(|i| motion.steps.get(i));
        index(step.map_or(start, |s| s.pose))
    };
    if poses.len() == 2 {
        let on: Vec<String> = (0..=count)
            .filter(|i| at(*i) == 1)
            .map(|i| format!("step == {i}"))
            .collect();
        let on = if on.is_empty() {
            "false".into()
        } else {
            on.join(" || ")
        };
        let _ = writeln!(out, "        {name}(on: {on})");
    } else {
        let mut pose = String::new();
        for i in 1..=count {
            let _ = write!(pose, "step == {i} ? {} : ", at(i));
        }
        let _ = writeln!(out, "        {name}(pose: {pose}{})", at(0));
    }
    out.push_str("    }\n}\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Body;
    use crate::motion::{Motion, Pose, Step};
    use crate::paint::Rgba;

    fn board() -> (Document, Board) {
        let mut board = Board::new(9, "play & pause", 40.0, 40.0);
        board.nodes = vec![
            Arc::new(Node {
                fill: Paint::Flat(Ink::Named("azure".into(), 255)),
                ..Node::new(
                    1,
                    "Dot",
                    Body::Shape(Shape::Ellipse {
                        center: Point::new(20.0, 20.0),
                        radii: Vec2::new(8.0, 8.0),
                        start: 0.0,
                        sweep: 360.0,
                        hole: 0.0,
                    }),
                )
            }),
            Arc::new(Node {
                stroke: Some(Stroke::new(Ink::Own(Rgba::BLACK), 2.0)),
                ..Node::new(
                    2,
                    "Line",
                    Body::Shape(Shape::Path {
                        subs: Sub::all_of(&BezPath::from_svg("M4 4H36C36 10 20 10 20 4").unwrap()),
                        winding: Winding::NonZero,
                    }),
                )
            }),
        ];
        (Document::default(), board)
    }

    fn evaluator() -> Evaluator {
        Evaluator::new(Arc::default())
    }

    #[test]
    fn a_still_board_is_one_canvas() {
        let (document, board) = board();
        let text = write(&document, &board, &mut evaluator(), Options::default());
        let want = "\
View PlayPause() {
    Canvas #[width: 40, height: 40] {
        circle(cx: 20, cy: 20, r: 8, fill: 0x2E9BFF)
        path(stroke: 0x000000, stroke_width: 2, cap: round, join: round) {
            move(4, 4) line(36, 4) cubic(36, 10, 20, 10, 20, 4)
        }
    }
}
";
        assert_eq!(text, want);
        let options = Options {
            names: true,
            scale: 2.0,
            ..Options::default()
        };
        let text = write(&document, &board, &mut evaluator(), options);
        assert!(text.contains("inject Theme as t"));
        assert!(text.contains("circle(cx: 40, cy: 40, r: 16, fill: t.azure)"));
        assert!(theme(&document).contains("[theme.color.dark]\nink = \"#EEF2F7\""));
    }

    #[test]
    fn what_only_turns_is_moved_whole_and_the_rest_goes_point_by_point() {
        let (document, mut board) = board();
        let mut far = Node::clone(&board.nodes[0]);
        far.turn = 90.0;
        far.shift(Vec2::new(6.0, 0.0));
        let mut bent = Node::clone(&board.nodes[1]);
        if let Body::Shape(Shape::Path { subs, .. }) = &mut bent.body {
            subs[0].knots[1].at.y = 9.0;
        }
        board.motion = Motion {
            poses: vec![Pose {
                id: 5,
                name: "Far".into(),
                nodes: BTreeMap::from([(1, Arc::new(far)), (2, Arc::new(bent))]),
            }],
            steps: vec![Step::to(5), Step::to(REST)],
            loops: true,
        };
        let text = write(&document, &board, &mut evaluator(), Options::default());
        assert!(
            text.starts_with("View PlayPause(on: Bool = false) {"),
            "{text}"
        );
        let curve = "with anim.spring(stiffness: 260, damping_ratio: 0.74)";
        assert!(
            text.contains(&format!("translate.x: on ? 18 : 12 {curve}")),
            "{text}"
        );
        assert!(text.contains(&format!("rotate: on ? 90deg : 0deg {curve}")));
        assert!(
            text.contains(&format!("line(36, on ? 9 : 4 {curve})")),
            "{text}"
        );
        assert!(text.contains("View PlayPauseMotion()"));
        assert!(text.contains("when step == 2 { after"));
        assert!(text.contains("PlayPause(on: step == 1)"));
    }

    #[test]
    fn names_are_ones_byld_takes() {
        assert_eq!(view_name("arrow-left"), "ArrowLeft");
        assert_eq!(view_name("2 lines"), "Drawing2Lines");
        assert_eq!(view_name("¿?"), "Drawing");
        assert_eq!(token("deep sea"), "deepSea");
    }
}
