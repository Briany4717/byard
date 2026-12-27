//! A board as byld: a view that draws it on a `Canvas`, with its poses to go between.
//!
//! What the shapes were made with is done here: an effect or a joint comes out as the
//! paths it makes. What moves from a pose to the next comes out as numbers that say
//! `with`, so in the app it is one more thing that follows a `var`. A shape that only
//! turns, grows, fades or goes elsewhere is moved whole, which costs the app no new
//! mesh, and one that turns into another is a canvas with both of them and one number
//! that says how far it is, however many points it has.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use kurbo::{Affine, BezPath, Point, Rect, Vec2};

use crate::doc::{Board, Document, Id, Node};
use crate::eval::{Evaluator, Piece, along, goes_along, ring_count, rings};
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
    /// Whether that curve goes past its end before it stays there.
    past: bool,
    out: String,
    names_used: bool,
    /// How far what is written may be from what is drawn.
    tolerance: f64,
    /// How the canvases of the view are opened, and whether one is open.
    canvas: String,
    open: bool,
    /// How far in the next line is.
    level: usize,
}

const PLACES: usize = 2;

impl Writer<'_> {
    /// Writes a line of the view, as far in as it is.
    fn line(&mut self, text: &str) {
        let _ = writeln!(self.out, "{:1$}{text}", "", self.level * 4);
    }

    /// Opens a canvas over all there is to draw on, when none is.
    fn open(&mut self) {
        if !std::mem::replace(&mut self.open, true) {
            self.line(&format!("Canvas #[{}] {{", self.canvas));
            self.level += 1;
        }
    }

    /// Closes the one that is open: what is next has to be over it.
    fn close(&mut self) {
        if std::mem::take(&mut self.open) {
            self.level -= 1;
            self.line("}");
        }
    }

    /// What `draw` writes, in a stack of its own with `attrs`.
    fn stack(&mut self, attrs: &str, draw: impl FnOnce(&mut Self)) {
        self.close();
        self.line(&format!("ZStack #[{attrs}] {{"));
        self.level += 1;
        draw(self);
        self.close();
        self.level -= 1;
        self.line("}");
    }

    /// One value for each pose as an expression.
    fn choice(&self, values: &[String], delay: f64) -> String {
        let Some(first) = values.first() else {
            return String::new();
        };
        if values.iter().all(|v| v == first) {
            return crate::paint::copy_text(first);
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
            return crate::paint::copy_text(&self.curve);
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
            return Some(format!("{name}: {}", self.choice(&texts, delay)));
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
    fn piece(&mut self, pieces: &[Piece], shape: Option<&Shape>, shift: Vec2, delay: f64) {
        let Some(first) = pieces.first() else { return };
        let still = pieces.iter().all(|p| p == first);
        let opacity: Vec<String> = pieces.iter().map(|p| number(p.opacity, 3)).collect();
        let whole = opacity.iter().all(|o| o == "1");
        let parts = self.parts(pieces, still, delay);
        let seen = if whole {
            String::new()
        } else {
            format!("opacity: {}", self.choice(&opacity, delay))
        };
        if !whole && parts.len() > 1 {
            // What one of them covers of another stays covered when light comes through.
            let attrs = format!("{}, alignment: top_start, {seen}", self.canvas);
            self.stack(&attrs, |w| {
                for (path, args) in &parts {
                    w.part(path, args, None, shift, delay);
                }
            });
            return;
        }
        for (path, mut args) in parts {
            // The word a canvas has for it, when it is the shape as it was drawn.
            let word = shape
                .filter(|_| still && path.len() == 1 && path[0] == first.path)
                .and_then(|s| self.word(s, shift));
            if !whole {
                args = format!("{args}, {seen}");
            }
            self.part(&path, &args, word, shift, delay);
        }
    }

    fn part(
        &mut self,
        path: &[BezPath],
        args: &str,
        word: Option<String>,
        shift: Vec2,
        delay: f64,
    ) {
        match word {
            Some(word) => {
                self.open();
                self.line(&format!("{word}, {args})"));
            }
            None => self.path(path, args, shift, delay),
        }
    }

    /// The paths a piece is drawn as, the ones at the back first, each with its paint.
    fn parts(&mut self, pieces: &[Piece], still: bool, delay: f64) -> Vec<(Vec<BezPath>, String)> {
        fn line_of<'a>(p: &'a Piece, fallback: &'a Stroke) -> &'a Stroke {
            p.stroke.as_ref().unwrap_or(fallback)
        }
        let first = &pieces[0];
        let tolerance = self.tolerance;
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
                for (wide, much) in rings(first.glow, ring_count(first.glow).min(20)) {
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
            if let Some(mut args) = self.fill_args("gradient", paints, delay) {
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
                    None => crate::eval::copy_path(&p.path),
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
        let ramp = matches!(&stroke.paint, Paint::Gradient(_));
        if goes_along(&stroke.paint) {
            self.parts_along(pieces, &strokes, still, delay, &mut out);
            return out;
        }
        if stroke.side != Side::Center || ramp || first.clip.is_some() {
            // A canvas has no such line, and its outline is a shape as any other.
            let paints: Vec<(&Paint, f64)> = pieces
                .iter()
                .zip(&strokes)
                .map(|(p, s)| (&s.paint, p.turned))
                .collect();
            let paints = if still { &paints[..1] } else { &paints };
            if let Some(args) = self.fill_args("gradient", paints, delay) {
                let path = paths(&|p| clip(p, p.line_region(line_of(p, stroke), tolerance)).path());
                out.push((path, args));
            }
            return out;
        }
        let widths: Vec<f64> = strokes.iter().map(|s| s.width).collect();
        let widths = if still { &widths[..1] } else { &widths };
        let paints: Vec<(&Paint, f64)> = strokes.iter().map(|s| (&s.paint, 0.0)).collect();
        let paints = if still { &paints[..1] } else { &paints };
        let Some(mut args) = self.fill_args("stroke_gradient", paints, delay) else {
            return out;
        };
        args += &self.pen(stroke, widths, delay);
        let path = paths(&|p| match line_of(p, stroke).dash {
            Some(dash) => crate::eval::dashes(&p.path, dash, line_of(p, stroke).offset),
            None => crate::eval::copy_path(&p.path),
        });
        out.push((path, args));
        out
    }

    /// What a canvas is told of a pen that is `widths` wide in each pose.
    fn pen(&self, stroke: &Stroke, widths: &[f64], delay: f64) -> String {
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
        format!(
            ", stroke_width: {}, cap: {cap}, join: {join}",
            self.number(widths, delay)
        )
    }

    /// A line with a ramp along it as parts of one colour each. A canvas' own ramp goes
    /// over the box of a path and not along it.
    fn parts_along(
        &self,
        pieces: &[Piece],
        strokes: &[&Stroke],
        still: bool,
        delay: f64,
        out: &mut Vec<(Vec<BezPath>, String)>,
    ) {
        // One that turns into another is drawn anew at each frame.
        let count = if still { 48 } else { 16 };
        let tolerance = self.tolerance;
        let poses = if still { 1 } else { pieces.len() };
        let of = |(piece, stroke): (&Piece, &&Stroke)| {
            let Paint::Gradient(g) = &stroke.paint else {
                return Vec::new();
            };
            let color = |i: &crate::paint::Ink| self.document.color(i, self.options.dark);
            let ramp = crate::paint::Ramp::new(g, Rect::ZERO, 0.0, color);
            let dash = stroke.dash.map(|d| (d, stroke.offset));
            let parts = along(&piece.path, dash, count, tolerance);
            let cut = stroke.side != Side::Center || piece.clip.is_some();
            let shape = |path: BezPath| {
                if !cut {
                    return path;
                }
                let line = Region::stroked(&path, stroke.width, stroke.cap, stroke.join, tolerance);
                match &piece.clip {
                    Some(c) => line
                        .within(&Region::of(c, Winding::NonZero, tolerance))
                        .path(),
                    None => line.path(),
                }
            };
            parts
                .into_iter()
                .map(|(path, t)| (shape(path), ramp.at(t).byld()))
                .collect()
        };
        let all: Vec<Vec<(BezPath, String)>> =
            pieces.iter().zip(strokes).take(poses).map(of).collect();
        let (Some(first), Some(stroke)) = (all.first(), strokes.first()) else {
            return;
        };
        let widths: Vec<f64> = strokes.iter().take(poses).map(|s| s.width).collect();
        let cut = stroke.side != Side::Center || pieces[0].clip.is_some();
        for (i, rest) in first.iter().enumerate() {
            // A pose with fewer dashes keeps the first one's for the rest.
            let own = all.iter().map(|parts| parts.get(i).unwrap_or(rest));
            let (paths, colors): (Vec<BezPath>, Vec<String>) = own.cloned().unzip();
            let color = self.choice(&colors, delay);
            let args = if cut {
                format!("fill: {color}")
            } else {
                format!("stroke: {color}{}", self.pen(stroke, &widths, delay))
            };
            out.push((paths, args));
        }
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

    /// A path that goes from one pose's to the next.
    fn path(&mut self, paths: &[BezPath], args: &str, shift: Vec2, delay: f64) {
        let all: Vec<Vec<Sub>> = paths.iter().map(Sub::all_of).collect();
        let count = all.iter().map(Vec::len).max().unwrap_or(0);
        if count == 0 {
            return;
        }
        let subs: Vec<Vec<Sub>> = (0..count)
            .map(|i| {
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
                motion::matched_all(&own)
            })
            .collect();
        let moving = std::cell::Cell::new(0);
        let commands = |value: &dyn Fn(&[f64]) -> String| -> Vec<String> {
            let of = |subs: &Vec<Sub>| Self::commands(subs, shift, value);
            subs.iter().flat_map(of).collect()
        };
        let points = commands(&|v| {
            moving.set(moving.get() + usize::from(v.iter().any(|x| (x - v[0]).abs() > 1e-6)));
            self.number(v, delay)
        });
        if moving.get() <= 4 || paths.len() != 2 {
            self.open();
            self.write_path(args, &points);
            return;
        }
        // The canvas has both, and one number goes from the one to the other.
        self.close();
        let k = self.options.scale;
        let blend = |a: f64, b: f64| commands(&|v| number((v[0] * a + v[1] * b) * k, PLACES));
        // The number goes round after the last, so a curve that goes past its end needs
        // what is past it on both sides.
        let (forms, ends) = if self.past {
            let forms = vec![
                blend(2.0, -1.0),
                blend(1.0, 0.0),
                blend(0.0, 1.0),
                blend(-1.0, 2.0),
            ];
            (forms, ["1.0", "2.0"])
        } else {
            (vec![blend(1.0, 0.0), blend(0.0, 1.0)], ["0.0", "1.0"])
        };
        let far = self.choice(&ends.map(String::from), delay);
        self.line(&format!("Canvas #[{}, morph: {far}] {{", self.canvas));
        self.level += 1;
        for form in &forms {
            self.write_path(args, form);
        }
        self.level -= 1;
        self.line("}");
    }

    fn write_path(&mut self, args: &str, commands: &[String]) {
        self.line(&format!("path({args}) {{"));
        self.level += 1;
        let mut line = String::new();
        let room = 96_usize.saturating_sub(self.level * 4);
        for command in commands {
            if !line.is_empty() && line.len() + command.len() > room {
                self.line(line.trim_end());
                line.clear();
            }
            line += command;
            line.push(' ');
        }
        self.line(line.trim_end());
        self.level -= 1;
        self.line("}");
    }

    /// The commands of a subpath, which is `subs` in the poses. `value` writes what a
    /// number is in each of them.
    fn commands(subs: &[Sub], shift: Vec2, value: &dyn Fn(&[f64]) -> String) -> Vec<String> {
        let Some(first) = subs.first() else {
            return Vec::new();
        };
        let pair = |at: &dyn Fn(&Sub) -> Point| {
            let points: Vec<Point> = subs.iter().map(|s| at(s) + shift).collect();
            let xs: Vec<f64> = points.iter().map(|p| p.x).collect();
            let ys: Vec<f64> = points.iter().map(|p| p.y).collect();
            format!("{}, {}", value(&xs), value(&ys))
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

/// Whether a value on this curve goes past where it is going.
const fn goes_past(ease: Ease) -> bool {
    matches!(ease, Ease::Spring { damping, .. } if damping < 0.999)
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
        tolerance: Evaluator::tolerance(board) * 0.5,
        canvas: String::new(),
        open: false,
        level: 2,
        past: goes_past(step.ease),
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
    writer.canvas = format!("width: {width}, height: {height}");
    for (i, node) in boards[0].nodes.iter().enumerate() {
        let own: Vec<Arc<Node>> = boards
            .iter()
            .filter_map(|b| b.nodes.get(i).cloned())
            .collect();
        let delay = node.delay * step.moves();
        if let Some(moved) = moved(&own, evaluator, tolerance) {
            writer.close();
            write_moved(&mut writer, &moved, board, delay);
            continue;
        }
        let drawn: Vec<Arc<Vec<Piece>>> =
            own.iter().map(|n| evaluator.node(n, tolerance)).collect();
        let count = drawn.iter().map(|d| d.len()).max().unwrap_or(0);
        if count == 0 {
            continue;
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
                            ..p.duplicate()
                        })
                    })
                })
                .collect();
            let shape = pieces
                .first()
                .and_then(|p| board.node(p.node))
                .and_then(|n| n.shape())
                .filter(|s| pieces[0].path == s.path());
            writer.piece(&pieces, shape, Vec2::ZERO, delay);
        }
    }
    writer.close();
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
    let layers = body.lines().filter(|l| *l == "        }").count();
    if layers == 1 && body.starts_with("        Canvas") && ground.is_empty() {
        // One canvas is the view.
        for line in body.lines() {
            let _ = writeln!(out, "{}", line.strip_prefix("    ").unwrap_or(line));
        }
    } else {
        let _ = writeln!(
            out,
            "    ZStack #[width: {width}, height: {height}, alignment: top_start{ground}] {{"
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
    let canvas = format!(
        "width: {}, height: {}",
        number(hx * 2.0 * k, 2),
        number(hy * 2.0 * k, 2)
    );
    let mut attrs = format!("{canvas}, alignment: top_start, origin: center");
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
    let shift = -corner.to_vec2();
    let own = std::mem::replace(&mut writer.canvas, canvas);
    writer.stack(&attrs, |w| {
        for piece in moved.pieces.iter() {
            let shape = board
                .node(piece.node)
                .and_then(|n| n.shape())
                .filter(|s| piece.path == s.path());
            w.piece(std::slice::from_ref(piece), shape, shift, 0.0);
        }
    });
    writer.canvas = own;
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
    fn a_shape_that_turns_into_another_is_one_number_and_not_one_for_each_point() {
        let (document, mut board) = board();
        let mut wavy = Node::clone(&board.nodes[1]);
        if let Body::Shape(Shape::Path { subs, .. }) = &mut wavy.body {
            for knot in &mut subs[0].knots {
                knot.at.y += 2.0;
                knot.after.x += 1.0;
            }
        }
        let bend = |damping| Step {
            ease: Ease::Spring {
                stiffness: 200.0,
                damping,
            },
            ..Step::to(5)
        };
        board.motion.poses = vec![Pose {
            id: 5,
            name: "Wavy".into(),
            nodes: BTreeMap::from([(2, Arc::new(wavy))]),
        }];
        board.motion.steps = vec![bend(1.0), Step::to(REST)];
        let text = write(&document, &board, &mut evaluator(), Options::default());
        let head = "Canvas #[width: 40, height: 40, morph: on ? 1.0 : 0.0 with anim.spring(";
        assert!(text.contains(head), "{text}");
        assert_eq!(text.matches("path(").count(), 2);
        // A spring that goes past its end has what is past it to go to.
        board.motion.steps[0] = bend(0.5);
        let text = write(&document, &board, &mut evaluator(), Options::default());
        assert!(text.contains("morph: on ? 2.0 : 1.0 with"), "{text}");
        assert_eq!(text.matches("path(").count(), 4);
        assert_eq!(text.matches("with").count(), 1);
    }

    #[test]
    fn names_are_ones_byld_takes() {
        assert_eq!(view_name("arrow-left"), "ArrowLeft");
        assert_eq!(view_name("2 lines"), "Drawing2Lines");
        assert_eq!(view_name("¿?"), "Drawing");
        assert_eq!(token("deep sea"), "deepSea");
    }
}
