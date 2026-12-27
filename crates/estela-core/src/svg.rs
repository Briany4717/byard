//! Drawings as SVG, in and out.
//!
//! What comes in are shapes that can go on being changed: a rectangle is a rectangle
//! with its corners, a stroke is a stroke. What an SVG can hold and a board can't is
//! told by name.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::str::FromStr;
use std::sync::Arc;

use kurbo::{Affine, BezPath, Point, Rect, Vec2};
use roxmltree::Node as Element;

use crate::doc::{Board, Body, Document, Joint, Node};
use crate::eval::{Evaluator, Piece, along, goes_along};
use crate::format::{cap_name, join_name};
use crate::geom::{Cap, Join, Region, Winding};
use crate::icon::Drawn;
use crate::ops;
use crate::paint::{Gradient, Ink, Paint, Ramp, Rgba, Side, Stop, Stroke, Sweep};
use crate::shape::{Shape, Sub};
use crate::write::{number, path_text};

/// How an SVG is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// Whether its colours are the ones on a dark ground.
    pub dark: bool,
    /// Whether what is behind the board is in it.
    pub ground: bool,
    /// How many decimals its numbers have.
    pub places: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dark: false,
            ground: true,
            places: 2,
        }
    }
}

struct Writer<'a, F: Fn(&Ink) -> Rgba> {
    defs: String,
    body: String,
    next: usize,
    color: &'a F,
    options: Options,
    tolerance: f64,
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

/// ` name="…"` for a colour, and its opacity when it lets some through.
fn color_attr(name: &str, c: Rgba) -> String {
    let mut out = format!(" {name}=\"#{:02X}{:02X}{:02X}\"", c.r, c.g, c.b);
    if c.a < 255 {
        let _ = write!(
            out,
            " {name}-opacity=\"{}\"",
            number(f64::from(c.a) / 255.0, 3)
        );
    }
    out
}

impl<F: Fn(&Ink) -> Rgba> Writer<'_, F> {
    fn n(&self, v: f64) -> String {
        number(v, self.options.places)
    }

    fn id(&mut self, kind: char) -> String {
        self.next += 1;
        format!("{kind}{}", self.next)
    }

    /// The stops of a ramp. An SVG mixes in sRGB and Byard in `OKLab`, so there are some
    /// more between each two.
    fn stops(ramp: &Ramp) -> String {
        let mut out = String::new();
        let mut put = |at: f64, c: Rgba| {
            let _ = write!(
                out,
                "<stop offset=\"{}\"{}/>",
                number(at, 4),
                color_attr("stop-color", c).replace("stop-color-opacity", "stop-opacity")
            );
        };
        for (i, (at, c)) in ramp.stops.iter().enumerate() {
            if let Some((before, was)) = i.checked_sub(1).and_then(|i| ramp.stops.get(i)) {
                if was != c {
                    for k in 1..4 {
                        let t = before + (at - before) * f64::from(k) / 4.0;
                        put(t, ramp.at(t));
                    }
                }
            }
            put(*at, *c);
        }
        out
    }

    /// The attribute that paints with `paint` over `area`, or none for a ramp an SVG
    /// has no word for.
    fn paint(&mut self, name: &str, paint: &Paint, area: Rect, turned: f64) -> Option<String> {
        let gradient = match paint {
            Paint::None => return Some(format!(" {name}=\"none\"")),
            Paint::Flat(ink) => return Some(color_attr(name, (self.color)(ink))),
            Paint::Gradient(g) => g,
        };
        let ramp = Ramp::new(gradient, area, turned, self.color);
        let g = ramp.gradient();
        let id = match g.sweep {
            Sweep::Linear => {
                let (dy, dx) = g.angle.to_radians().sin_cos();
                let reach = dx.abs() * 0.5 + dy.abs() * 0.5;
                let id = self.id('g');
                // Its lines are square to it in the box and not on the board, which is
                // what the transform is for.
                let _ = write!(
                    self.defs,
                    "<linearGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" gradientTransform=\"matrix({} 0 0 {} {} {})\">{}</linearGradient>",
                    number(0.5 - dx * reach, 4),
                    number(0.5 - dy * reach, 4),
                    number(0.5 + dx * reach, 4),
                    number(0.5 + dy * reach, 4),
                    self.n(area.width().max(1e-2)),
                    self.n(area.height().max(1e-2)),
                    self.n(area.x0),
                    self.n(area.y0),
                    Self::stops(&ramp),
                );
                id
            }
            Sweep::Radial => {
                let id = self.id('g');
                let _ = write!(
                    self.defs,
                    "<radialGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" cx=\"{}\" cy=\"{}\" r=\"{}\">{}</radialGradient>",
                    self.n(area.x0 + g.center.0 * area.width()),
                    self.n(area.y0 + g.center.1 * area.height()),
                    self.n(g.radius * area.width().max(area.height()) / 2.0),
                    Self::stops(&ramp),
                );
                id
            }
            Sweep::Conic | Sweep::Along => return None,
        };
        Some(format!(" {name}=\"url(#{id})\""))
    }

    fn clip(&mut self, path: &BezPath) -> String {
        let id = self.id('c');
        let _ = write!(
            self.defs,
            "<clipPath id=\"{id}\"><path d=\"{}\"/></clipPath>",
            path_text(path, self.options.places)
        );
        format!(" clip-path=\"url(#{id})\"")
    }

    /// A ramp round a point, as thin slices seen through `path`.
    fn conic(&mut self, path: &BezPath, gradient: &Gradient, area: Rect, turned: f64) {
        const SLICES: u32 = 90;
        let ramp = Ramp::new(gradient, area, turned, self.color);
        let g = ramp.gradient();
        let clip = self.clip(path);
        let center = Point::new(
            area.x0 + g.center.0 * area.width(),
            area.y0 + g.center.1 * area.height(),
        );
        // In shares of the box a slice is even, and on the board it is not.
        let far = 2.0 * (1.0 + g.center.0.abs() + g.center.1.abs());
        let at = |t: f64| {
            let way = Vec2::from_angle(g.angle.to_radians() + t * std::f64::consts::TAU) * far;
            center + Vec2::new(way.x * area.width(), way.y * area.height())
        };
        let _ = write!(self.body, "<g{clip}>");
        for i in 0..SLICES {
            let t = f64::from(i) / f64::from(SLICES);
            let mut slice = BezPath::new();
            slice.move_to(center);
            slice.line_to(at(t));
            // Each goes a little under the next, so no light comes between.
            slice.line_to(at(t + 1.6 / f64::from(SLICES)));
            slice.close_path();
            let color = color_attr("fill", ramp.at(t + 0.5 / f64::from(SLICES)));
            let _ = write!(
                self.body,
                "<path d=\"{}\"{color}/>",
                path_text(&slice, self.options.places)
            );
        }
        self.body.push_str("</g>");
    }

    fn line_attrs(&self, stroke: &Stroke, width: f64) -> String {
        let mut out = format!(" stroke-width=\"{}\"", self.n(width));
        if stroke.cap != Cap::Butt {
            let _ = write!(out, " stroke-linecap=\"{}\"", cap_name(stroke.cap));
        }
        if stroke.join != Join::Miter {
            let _ = write!(out, " stroke-linejoin=\"{}\"", join_name(stroke.join));
        }
        if let Some((on, off)) = stroke.dash {
            let _ = write!(out, " stroke-dasharray=\"{} {}\"", self.n(on), self.n(off));
            if stroke.offset.abs() > 1e-6 {
                let _ = write!(out, " stroke-dashoffset=\"{}\"", self.n(stroke.offset));
            }
        }
        out
    }

    fn piece(&mut self, piece: &Piece) {
        let mut group = String::new();
        if piece.opacity < 0.9995 {
            let _ = write!(group, " opacity=\"{}\"", number(piece.opacity, 3));
        }
        if let Some(clip) = &piece.clip {
            group += &self.clip(clip);
        }
        if piece.glow > 0.0 {
            let id = self.id('f');
            let wide = self.n(piece.glow * 0.5);
            let _ = write!(
                self.defs,
                "<filter id=\"{id}\" x=\"-100%\" y=\"-100%\" width=\"300%\" height=\"300%\"><feGaussianBlur stdDeviation=\"{wide}\"/><feMerge><feMergeNode/><feMergeNode in=\"SourceGraphic\"/></feMerge></filter>"
            );
            let _ = write!(group, " filter=\"url(#{id})\"");
        }
        let bounds = piece.bounds().unwrap_or(Rect::ZERO);
        let stroke = piece
            .stroke
            .as_ref()
            .filter(|s| s.paint.is_some() && s.width > 0.0);
        let rule = if piece.winding == Winding::EvenOdd {
            " fill-rule=\"evenodd\""
        } else {
            ""
        };
        // The whole of it when one element can say all there is to say.
        let start = self.body.len();
        let d = path_text(&piece.path, self.options.places);
        let fill = self.paint("fill", &piece.fill, bounds, piece.turned);
        let simple = stroke.is_none_or(|s| s.side == Side::Center && !goes_along(&s.paint));
        let reach = piece.reach().unwrap_or(bounds);
        let line = match stroke {
            Some(s) if simple => self
                .paint("stroke", &s.paint, reach, piece.turned)
                .map(|p| p + &self.line_attrs(s, s.width)),
            Some(_) => None,
            None => Some(String::new()),
        };
        if let (Some(fill), Some(line)) = (&fill, &line) {
            let _ = write!(self.body, "<path d=\"{d}\"{fill}{rule}{line}{group}/>");
            self.body.push('\n');
            return;
        }
        if !group.is_empty() {
            let _ = write!(self.body, "<g{group}>");
        }
        match (&fill, &piece.fill) {
            (Some(_), Paint::None) => {}
            (Some(fill), _) => {
                let _ = write!(self.body, "<path d=\"{d}\"{fill}{rule}/>");
            }
            (None, Paint::Gradient(g)) => {
                let seen = Region::of(&piece.path, piece.winding, self.tolerance).path();
                self.conic(&seen, g, bounds, piece.turned);
            }
            (None, _) => {}
        }
        if let Some(stroke) = stroke {
            self.line(piece, stroke, line, reach);
        }
        if !group.is_empty() {
            self.body.push_str("</g>");
        }
        if self.body.len() > start {
            self.body.push('\n');
        }
    }

    /// The line of a piece whose fill was written on its own.
    fn line(&mut self, piece: &Piece, stroke: &Stroke, line: Option<String>, reach: Rect) {
        if let Some(line) = line {
            let d = path_text(&piece.path, self.options.places);
            let _ = write!(self.body, "<path d=\"{d}\" fill=\"none\"{line}/>");
            return;
        }
        if goes_along(&stroke.paint) {
            if let Paint::Gradient(g) = &stroke.paint {
                let ramp = Ramp::new(g, Rect::ZERO, 0.0, self.color);
                let round = Stroke {
                    dash: None,
                    ..stroke.duplicate()
                };
                let attrs = self.line_attrs(&round, stroke.width);
                let _ = write!(self.body, "<g fill=\"none\"{attrs}>");
                let dash = stroke.dash.map(|d| (d, stroke.offset));
                for (part, t) in along(&piece.path, dash, 96, self.tolerance) {
                    let _ = write!(
                        self.body,
                        "<path d=\"{}\"{}/>",
                        path_text(&part, self.options.places + 1),
                        color_attr("stroke", ramp.at(t))
                    );
                }
                self.body.push_str("</g>");
            }
            return;
        }
        // A line on one side of its edge, or with a ramp round a point, is a shape.
        let path = piece.line_region(stroke, self.tolerance).path();
        match self.paint("fill", &stroke.paint, reach, piece.turned) {
            Some(fill) => {
                let d = path_text(&path, self.options.places);
                let _ = write!(self.body, "<path d=\"{d}\"{fill}/>");
            }
            None => {
                if let Paint::Gradient(g) = &stroke.paint {
                    self.conic(&path, g, reach, piece.turned);
                }
            }
        }
    }

    fn done(self, name: &str, width: f64, height: f64) -> String {
        let (w, h) = (number(width, 3), number(height, 3));
        let defs = if self.defs.is_empty() {
            String::new()
        } else {
            format!("<defs>{}</defs>\n", self.defs)
        };
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\n<title>{}</title>\n{defs}{}</svg>\n",
            escaped(name),
            self.body
        )
    }
}

/// `board` as an SVG.
#[must_use]
pub fn write(
    document: &Document,
    board: &Board,
    evaluator: &mut Evaluator,
    options: Options,
) -> String {
    let pieces = evaluator.board(board);
    let mut all: Vec<&Piece> = pieces.iter().flat_map(|p| p.iter()).collect();
    let ground;
    if options.ground && board.ground.is_some() {
        let whole = Rect::new(0.0, 0.0, board.width, board.height);
        ground = Piece::new(
            0,
            kurbo::Shape::to_path(&whole, 0.1),
            board.ground.duplicate(),
        );
        all.insert(0, &ground);
    }
    let color = |ink: &Ink| document.color(ink, options.dark);
    let mut writer = Writer {
        defs: String::new(),
        body: String::new(),
        next: 0,
        color: &color,
        options,
        tolerance: Evaluator::tolerance(board),
    };
    for piece in all {
        writer.piece(piece);
    }
    writer.done(&board.name, board.width, board.height)
}

/// An icon as an SVG. With no `drop` colour it is one path in the colour of the text
/// round it.
#[must_use]
pub fn write_icon(name: &str, icon: &Drawn, grid: f64, drop: Option<Rgba>) -> String {
    let d = |r: &Region| path_text(&r.path(), 2);
    let body = match drop {
        Some(color) if !icon.drop.is_empty() => format!(
            "<path d=\"{}\" fill=\"currentColor\"/>\n<path d=\"{}\"{}/>\n",
            d(&icon.ink),
            d(&icon.drop),
            color_attr("fill", color)
        ),
        _ => format!("<path d=\"{}\" fill=\"currentColor\"/>\n", d(&icon.whole())),
    };
    let side = number(grid, 3);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{side}\" height=\"{side}\" viewBox=\"0 0 {side} {side}\">\n<title>{}</title>\n{body}</svg>\n",
        escaped(name)
    )
}

/// What an SVG says how to paint with, as it goes down from an element to the ones in
/// it.
#[derive(Clone)]
struct Style {
    fill: Source,
    stroke: Source,
    color: Rgba,
    fill_opacity: f64,
    stroke_opacity: f64,
    width: f64,
    cap: Cap,
    join: Join,
    winding: Winding,
    dash: Option<(f64, f64)>,
    offset: f64,
    hidden: bool,
}

/// Where a paint comes from.
#[derive(Clone)]
enum Source {
    None,
    Flat(Rgba),
    /// The colour of the text round the picture.
    Current,
    /// A gradient of the file, by its id.
    Ramp(String),
}

impl Source {
    fn duplicate(&self) -> Self {
        match self {
            Self::None => Self::None,
            Self::Flat(c) => Self::Flat(*c),
            Self::Current => Self::Current,
            Self::Ramp(id) => Self::Ramp(crate::paint::copy_text(id)),
        }
    }
}

impl Style {
    fn duplicate(&self) -> Self {
        Self {
            fill: self.fill.duplicate(),
            stroke: self.stroke.duplicate(),
            color: self.color,
            fill_opacity: self.fill_opacity,
            stroke_opacity: self.stroke_opacity,
            width: self.width,
            cap: self.cap,
            join: self.join,
            winding: self.winding,
            dash: self.dash,
            offset: self.offset,
            hidden: self.hidden,
        }
    }
}

impl Default for Style {
    fn default() -> Self {
        Self {
            fill: Source::Flat(Rgba::BLACK),
            stroke: Source::None,
            color: Rgba::BLACK,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            width: 1.0,
            cap: Cap::Butt,
            join: Join::Miter,
            winding: Winding::NonZero,
            dash: None,
            offset: 0.0,
            hidden: false,
        }
    }
}

type Decls = Arc<[(String, String)]>;

struct Reading<'a, 'i, 'd> {
    document: &'d mut Document,
    evaluator: &'d mut Evaluator,
    ids: HashMap<&'a str, Element<'a, 'i>>,
    /// The rules of its `<style>`, a selector of one class, tag or id each.
    rules: Vec<(String, Decls)>,
    left_out: BTreeSet<&'static str>,
    /// How deep `<use>` has gone, since one can use itself.
    deep: usize,
}

/// Reads an SVG as a board. Says too what in it was left out.
///
/// # Errors
/// When it is not XML, or not an SVG.
pub fn read(
    document: &mut Document,
    text: &str,
    name: &str,
    evaluator: &mut Evaluator,
) -> Result<(Board, Vec<String>), String> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..roxmltree::ParsingOptions::default()
    };
    let xml = roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())?;
    let root = xml.root_element();
    if root.tag_name().name() != "svg" {
        return Err("it is not an SVG".into());
    }
    let view: Option<Vec<f64>> = root.attribute("viewBox").map(numbers);
    let length = |key: &str| root.attribute(key).and_then(unit);
    let (x, y, w, h) = match view.as_deref() {
        Some(&[x, y, w, h]) if w > 0.0 && h > 0.0 => (x, y, w, h),
        _ => (
            0.0,
            0.0,
            length("width").unwrap_or(100.0),
            length("height").unwrap_or(100.0),
        ),
    };
    let rules = xml
        .descendants()
        .filter(|n| n.has_tag_name((SVG, "style")) || n.has_tag_name("style"))
        .filter_map(|n| n.text())
        .flat_map(sheet)
        .collect();
    let ids = xml
        .descendants()
        .filter_map(|n| Some((n.attribute("id")?, n)))
        .collect();
    let mut board = Board::new(document.fresh(), name, w.max(1.0), h.max(1.0));
    let mut reading = Reading {
        document,
        evaluator,
        ids,
        rules,
        left_out: BTreeSet::new(),
        deep: 0,
    };
    let style = reading.style(root, &Style::default());
    board.nodes = reading.children(root, &style, Affine::translate((-x, -y)));
    let title = root
        .children()
        .find(|n| n.tag_name().name() == "title")
        .and_then(|n| n.text());
    if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
        board.name = title.to_string();
    }
    let left_out = reading.left_out.into_iter().map(String::from).collect();
    Ok((board, left_out))
}

const SVG: &str = "http://www.w3.org/2000/svg";

/// The numbers in a list, whatever is between them.
fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|v| v.parse().ok())
        .collect()
}

/// A length, whose unit is as good as pixels.
fn unit(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c)))
        .unwrap_or(text.len());
    let v: f64 = text[..end].trim_end_matches(['e', 'E']).parse().ok()?;
    Some(match &text[end..] {
        "pt" => v * 4.0 / 3.0,
        "mm" => v * 96.0 / 25.4,
        "cm" => v * 96.0 / 2.54,
        "in" => v * 96.0,
        "em" | "rem" => v * 16.0,
        "%" => return None,
        _ => v,
    })
}

fn declarations(text: &str) -> Vec<(String, String)> {
    text.split(';')
        .filter_map(|d| d.split_once(':'))
        .map(|(k, v)| {
            let v = v.trim().trim_end_matches("!important").trim_end();
            (k.trim().to_string(), v.to_string())
        })
        .collect()
}

/// The rules of a style sheet that say one class, tag or id.
fn sheet(text: &str) -> Vec<(String, Decls)> {
    let mut out = Vec::new();
    for rule in text.split('}') {
        let Some((selectors, body)) = rule.split_once('{') else {
            continue;
        };
        let said: Decls = declarations(body).into();
        for one in selectors.split(',') {
            out.push((one.trim().to_string(), Arc::clone(&said)));
        }
    }
    out
}

fn transform(text: &str) -> Affine {
    let mut out = Affine::IDENTITY;
    for call in text.split(')') {
        let Some((name, args)) = call.split_once('(') else {
            continue;
        };
        let v = numbers(args);
        let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
        out *= match name.trim_matches(|c: char| c == ',' || c.is_whitespace()) {
            "matrix" if v.len() == 6 => Affine::new([v[0], v[1], v[2], v[3], v[4], v[5]]),
            "translate" => Affine::translate((at(0), at(1))),
            "scale" => Affine::scale_non_uniform(at(0), v.get(1).copied().unwrap_or(at(0))),
            "rotate" => Affine::rotate_about(at(0).to_radians(), Point::new(at(1), at(2))),
            "skewX" => Affine::skew(at(0).to_radians().tan(), 0.0),
            "skewY" => Affine::skew(0.0, at(0).to_radians().tan()),
            _ => Affine::IDENTITY,
        };
    }
    out
}

/// A colour as CSS writes one, but for the few words nobody draws with.
fn css_color(text: &str) -> Option<Rgba> {
    let text = text.trim();
    if let Some(c) = Rgba::parse(text) {
        return Some(c);
    }
    let lower = text.to_ascii_lowercase();
    if let Some(args) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
    {
        let args = args.trim_end_matches(')').replace('/', " ");
        let parts: Vec<&str> = args
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .collect();
        let value = |i: usize, whole: f64| -> Option<f64> {
            let p = parts.get(i)?;
            match p.strip_suffix('%') {
                Some(p) => Some(p.parse::<f64>().ok()? / 100.0),
                None => Some(p.parse::<f64>().ok()? / whole),
            }
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "held between 0 and 255"
        )]
        let byte = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        return Some(Rgba {
            r: byte(value(0, 255.0)?),
            g: byte(value(1, 255.0)?),
            b: byte(value(2, 255.0)?),
            a: byte(value(3, 1.0).unwrap_or(1.0)),
        });
    }
    let hex = match lower.as_str() {
        "black" => 0x00_00_00,
        "white" => 0xFF_FF_FF,
        "red" => 0xFF_00_00,
        "green" => 0x00_80_00,
        "lime" => 0x00_FF_00,
        "blue" => 0x00_00_FF,
        "yellow" => 0xFF_FF_00,
        "orange" => 0xFF_A5_00,
        "gold" => 0xFF_D7_00,
        "purple" => 0x80_00_80,
        "pink" => 0xFF_C0_CB,
        "brown" => 0xA5_2A_2A,
        "gray" | "grey" => 0x80_80_80,
        "silver" => 0xC0_C0_C0,
        "cyan" | "aqua" => 0x00_FF_FF,
        "magenta" | "fuchsia" => 0xFF_00_FF,
        "teal" => 0x00_80_80,
        "navy" => 0x00_00_80,
        "maroon" => 0x80_00_00,
        "olive" => 0x80_80_00,
        "tomato" => 0xFF_63_47,
        "coral" => 0xFF_7F_50,
        "indigo" => 0x4B_00_82,
        "violet" => 0xEE_82_EE,
        "transparent" => {
            return Some(Rgba {
                a: 0,
                ..Rgba::BLACK
            });
        }
        _ => return None,
    };
    let [_, r, g, b] = u32::to_be_bytes(hex);
    Some(Rgba::rgb(r, g, b))
}

impl<'a, 'i> Reading<'a, 'i, '_> {
    /// What `element` says of `key`, by the last of its attribute, the sheet's rules
    /// and its own style.
    fn said(&self, element: Element<'a, 'i>, key: &str) -> Option<String> {
        let mut out = element.attribute(key).map(String::from);
        let tag = element.tag_name().name();
        let classes = element.attribute("class").unwrap_or("");
        for (selector, said) in &self.rules {
            let meets = match selector.strip_prefix('.') {
                Some(class) => classes.split_whitespace().any(|c| c == class),
                None => match selector.strip_prefix('#') {
                    Some(id) => element.attribute("id") == Some(id),
                    None => selector == tag || selector == "*",
                },
            };
            if meets {
                if let Some((_, v)) = said.iter().rev().find(|(k, _)| k == key) {
                    out = Some(crate::paint::copy_text(v));
                }
            }
        }
        if let Some(own) = element.attribute("style") {
            if let Some((_, v)) = declarations(own).into_iter().rev().find(|(k, _)| k == key) {
                out = Some(v);
            }
        }
        out.filter(|v| v != "inherit")
    }

    fn style(&mut self, element: Element<'a, 'i>, over: &Style) -> Style {
        let mut s = over.duplicate();
        let number = |v: String| v.trim().trim_end_matches('%').parse::<f64>().ok();
        let share = |v: String| {
            let whole = if v.trim_end().ends_with('%') {
                100.0
            } else {
                1.0
            };
            number(v).map(|n| (n / whole).clamp(0.0, 1.0))
        };
        if let Some(c) = self.said(element, "color").as_deref().and_then(css_color) {
            s.color = c;
        }
        for (key, line) in [("fill", false), ("stroke", true)] {
            let Some(v) = self.said(element, key) else {
                continue;
            };
            let v = v.trim();
            let source = if v == "none" {
                Source::None
            } else if v.eq_ignore_ascii_case("currentcolor") {
                Source::Current
            } else if let Some(id) = v.strip_prefix("url(") {
                let id = id.split(')').next().unwrap_or("");
                Source::Ramp(id.trim_matches(['"', '\'', '#', ' ']).to_string())
            } else if let Some(c) = css_color(v) {
                Source::Flat(c)
            } else {
                continue;
            };
            if line {
                s.stroke = source;
            } else {
                s.fill = source;
            }
        }
        if let Some(v) = self.said(element, "fill-opacity").and_then(share) {
            s.fill_opacity = v;
        }
        if let Some(v) = self.said(element, "stroke-opacity").and_then(share) {
            s.stroke_opacity = v;
        }
        if let Some(v) = self.said(element, "stroke-width").as_deref().and_then(unit) {
            s.width = v.max(0.0);
        }
        match self.said(element, "stroke-linecap").as_deref() {
            Some("round") => s.cap = Cap::Round,
            Some("square") => s.cap = Cap::Square,
            Some("butt") => s.cap = Cap::Butt,
            _ => {}
        }
        match self.said(element, "stroke-linejoin").as_deref() {
            Some("round") => s.join = Join::Round,
            Some("bevel") => s.join = Join::Bevel,
            Some("miter") => s.join = Join::Miter,
            _ => {}
        }
        match self.said(element, "fill-rule").as_deref() {
            Some("evenodd") => s.winding = Winding::EvenOdd,
            Some("nonzero") => s.winding = Winding::NonZero,
            _ => {}
        }
        if let Some(v) = self.said(element, "stroke-dasharray") {
            let all = numbers(&v);
            if all.len() > 2 {
                self.left_out.insert("dashes of more than one length");
            }
            s.dash = match all.as_slice() {
                [] => None,
                [on] => Some((*on, *on)),
                [on, off, ..] => Some((*on, *off)),
            };
        }
        if let Some(v) = self.said(element, "stroke-dashoffset").and_then(number) {
            s.offset = v;
        }
        let gone = |v: Option<String>, word: &str| v.as_deref() == Some(word);
        s.hidden |= gone(self.said(element, "display"), "none")
            || gone(self.said(element, "visibility"), "hidden");
        s
    }

    fn children(&mut self, element: Element<'a, 'i>, style: &Style, way: Affine) -> Vec<Arc<Node>> {
        let mut out = Vec::new();
        for child in element.children().filter(Element::is_element) {
            out.extend(self.element(child, style, way));
        }
        out
    }

    fn element(
        &mut self,
        element: Element<'a, 'i>,
        over: &Style,
        way: Affine,
    ) -> Option<Arc<Node>> {
        let style = self.style(element, over);
        if style.hidden {
            return None;
        }
        let mut way = way
            * element
                .attribute("transform")
                .map_or(Affine::IDENTITY, transform);
        let tag = element.tag_name().name();
        let n = |key: &str| element.attribute(key).and_then(unit).unwrap_or(0.0);
        let shape = match tag {
            "g" | "a" | "svg" | "switch" => {
                if tag == "svg" {
                    way *= Affine::translate((n("x"), n("y")));
                }
                let nodes = self.children(element, &style, way);
                return self.grouped(element, nodes);
            }
            "use" => {
                let href = element
                    .attributes()
                    .find(|a| a.name() == "href")
                    .map(|a| a.value().trim_start_matches('#'));
                let used = href.and_then(|h| self.ids.get(h).copied())?;
                if self.deep > 8 {
                    return None;
                }
                self.deep += 1;
                let way = way * Affine::translate((n("x"), n("y")));
                let made = if used.tag_name().name() == "symbol" {
                    let nodes = self.children(used, &style, way);
                    self.grouped(element, nodes)
                } else {
                    self.element(used, &style, way)
                };
                self.deep -= 1;
                return made;
            }
            "rect" => {
                let rect = Rect::new(n("x"), n("y"), n("x") + n("width"), n("y") + n("height"));
                let of = |key: &str| element.attribute(key).and_then(unit);
                let r = of("rx").or_else(|| of("ry")).unwrap_or(0.0);
                let r = r.min(rect.width() / 2.0).min(rect.height() / 2.0);
                Shape::Rect {
                    rect,
                    radii: [r; 4],
                    smooth: 0.0,
                }
            }
            "circle" | "ellipse" => {
                let (rx, ry) = if tag == "circle" {
                    (n("r"), n("r"))
                } else {
                    (n("rx"), n("ry"))
                };
                Shape::Ellipse {
                    center: Point::new(n("cx"), n("cy")),
                    radii: Vec2::new(rx, ry),
                    start: 0.0,
                    sweep: 360.0,
                    hole: 0.0,
                }
            }
            "line" => {
                let mut path = BezPath::new();
                path.move_to((n("x1"), n("y1")));
                path.line_to((n("x2"), n("y2")));
                through(&path, style.winding)
            }
            "polyline" | "polygon" => {
                let all = numbers(element.attribute("points").unwrap_or(""));
                let mut path = BezPath::new();
                for (i, p) in all.chunks_exact(2).enumerate() {
                    if i == 0 {
                        path.move_to((p[0], p[1]));
                    } else {
                        path.line_to((p[0], p[1]));
                    }
                }
                if tag == "polygon" {
                    path.close_path();
                }
                through(&path, style.winding)
            }
            "path" => {
                let d = element.attribute("d").unwrap_or("");
                let Ok(path) = BezPath::from_svg(d) else {
                    self.left_out.insert("a path that can't be read");
                    return None;
                };
                through(&path, style.winding)
            }
            "text" => {
                self.left_out.insert("text");
                return None;
            }
            "image" => {
                self.left_out.insert("pictures");
                return None;
            }
            "foreignObject" => {
                self.left_out.insert("foreign content");
                return None;
            }
            "animate" | "animateTransform" | "animateMotion" => {
                self.left_out.insert("animation");
                return None;
            }
            _ => return None,
        };
        let empty = match &shape {
            Shape::Path { subs, .. } => subs.is_empty(),
            other => other.path_bounds().area() <= 0.0,
        };
        if empty {
            return None;
        }
        self.shape(element, shape, &style, way)
    }

    fn shape(
        &mut self,
        element: Element<'a, 'i>,
        shape: Shape,
        style: &Style,
        way: Affine,
    ) -> Option<Arc<Node>> {
        let flat = shape.path_bounds();
        let id = self.document.fresh();
        let name = Self::name(element);
        let mut node = Node::new(id, name, Body::Shape(shape));
        node.fill = self.paint(&style.fill, style.color, style.fill_opacity, flat);
        let line = self.paint(&style.stroke, style.color, style.stroke_opacity, flat);
        if line.is_some() && style.width > 0.0 {
            node.stroke = Some(Stroke {
                paint: line,
                cap: style.cap,
                join: style.join,
                dash: style.dash,
                offset: style.offset,
                ..Stroke::new(Ink::Own(Rgba::BLACK), style.width)
            });
        }
        if !node.fill.is_some() && node.stroke.is_none() {
            return None;
        }
        let node = Arc::new(node);
        let node = if way == Affine::IDENTITY {
            node
        } else {
            Arc::new(ops::mapped(&node, way, true, self.evaluator))
        };
        self.dressed(element, node)
    }

    /// `node` with the opacity and the clip of its element.
    fn dressed(&mut self, element: Element<'a, 'i>, node: Arc<Node>) -> Option<Arc<Node>> {
        let mut node = node;
        for (key, what) in [("filter", "filters"), ("mask", "masks")] {
            if self.said(element, key).is_some_and(|v| v != "none") {
                self.left_out.insert(what);
            }
        }
        if let Some(v) = self
            .said(element, "opacity")
            .and_then(|v| v.parse::<f64>().ok())
        {
            if v <= 0.0 {
                return None;
            }
            Arc::make_mut(&mut node).opacity = v.min(1.0);
        }
        let clip = self.said(element, "clip-path");
        let clip = clip.as_deref().and_then(|v| v.strip_prefix("url("));
        if let Some(id) = clip.map(|v| v.trim_end_matches(')').trim_matches(['"', '\'', '#'])) {
            if let Some(found) = self.ids.get(id).copied() {
                let shapes = self.children(found, &Style::default(), Affine::IDENTITY);
                if !shapes.is_empty() {
                    self.left_out.remove("masks");
                    let mask = if shapes.len() == 1 {
                        Arc::clone(&shapes[0])
                    } else {
                        let id = self.document.fresh();
                        Arc::new(Node::new(
                            id,
                            "Mask",
                            Body::Group {
                                nodes: shapes,
                                joint: Joint::Union,
                            },
                        ))
                    };
                    let id = self.document.fresh();
                    node = Arc::new(Node::new(
                        id,
                        "Clip",
                        Body::Group {
                            nodes: vec![mask, node],
                            joint: Joint::Mask,
                        },
                    ));
                }
            }
        }
        Some(node)
    }

    fn grouped(&mut self, element: Element<'a, 'i>, nodes: Vec<Arc<Node>>) -> Option<Arc<Node>> {
        let plain = ["opacity", "clip-path"]
            .iter()
            .all(|key| self.said(element, key).is_none());
        // A group of one that says nothing is what is in it.
        let node = match nodes.len() {
            0 => return None,
            1 if plain => return nodes.into_iter().next(),
            _ => {
                let id = self.document.fresh();
                let name = Self::name(element);
                Arc::new(Node::new(
                    id,
                    name,
                    Body::Group {
                        nodes,
                        joint: Joint::None,
                    },
                ))
            }
        };
        self.dressed(element, node)
    }

    fn name(element: Element<'a, 'i>) -> String {
        let own = element
            .children()
            .find(|n| n.tag_name().name() == "title")
            .and_then(|n| n.text())
            .or_else(|| element.attribute("id"));
        if let Some(own) = own.map(str::trim).filter(|t| !t.is_empty()) {
            return own.to_string();
        }
        match element.tag_name().name() {
            "g" | "use" | "svg" | "a" => "Group",
            "rect" => "Rectangle",
            "circle" => "Circle",
            "ellipse" => "Ellipse",
            "line" | "polyline" => "Line",
            "polygon" => "Polygon",
            _ => "Path",
        }
        .to_string()
    }

    fn paint(&mut self, source: &Source, current: Rgba, much: f64, area: Rect) -> Paint {
        let flat = |c: Rgba| Paint::Flat(Ink::Own(c.faded(much)));
        match source {
            Source::None => Paint::None,
            Source::Flat(c) => flat(*c),
            Source::Current => Paint::Flat(
                Ink::Named("ink".into(), 255).at_alpha(much * f64::from(current.a) / 255.0),
            ),
            Source::Ramp(id) => match self.gradient(id, area, much) {
                Some(g) => Paint::Gradient(g),
                None => Paint::None,
            },
        }
    }

    fn gradient(&mut self, id: &str, area: Rect, much: f64) -> Option<Gradient> {
        let own = self.ids.get(id).copied()?;
        // What one does not say it takes from the one it points at.
        let mut chain = vec![own];
        while let Some(next) = chain
            .last()
            .and_then(|e| e.attributes().find(|a| a.name() == "href"))
            .and_then(|a| self.ids.get(a.value().trim_start_matches('#')).copied())
        {
            if chain.len() > 8 {
                break;
            }
            chain.push(next);
        }
        let said = |key: &str| chain.iter().find_map(|e| e.attribute(key));
        let mut stops: Vec<Stop> = Vec::new();
        for stop in chain
            .iter()
            .map(|e| e.children().filter(|c| c.tag_name().name() == "stop"))
            .find_map(|s| {
                let all: Vec<_> = s.collect();
                (!all.is_empty()).then_some(all)
            })?
        {
            let share = |v: String| {
                let whole = if v.trim_end().ends_with('%') {
                    100.0
                } else {
                    1.0
                };
                v.trim()
                    .trim_end_matches('%')
                    .parse::<f64>()
                    .ok()
                    .map(|n| n / whole)
            };
            let at = self.said(stop, "offset").and_then(share).unwrap_or(0.0);
            let c = self.said(stop, "stop-color").as_deref().and_then(css_color);
            let a = self
                .said(stop, "stop-opacity")
                .and_then(share)
                .unwrap_or(1.0);
            stops.push(Stop {
                at: at.clamp(0.0, 1.0),
                ink: Ink::Own(c.unwrap_or(Rgba::BLACK).faded(a * much)),
            });
        }
        if stops.len() > crate::paint::MOST_STOPS {
            self.left_out.insert("gradient colours past the eighth");
            thin_out(&mut stops);
        }
        if stops.len() == 1 {
            stops.push(stops[0].duplicate());
        }
        let user = said("gradientUnits") == Some("userSpaceOnUse");
        let own_way = said("gradientTransform").map_or(Affine::IDENTITY, transform);
        let place = |key: &str, usual: f64, side: f64| {
            said(key).map_or(usual, |v| match v.trim().strip_suffix('%') {
                Some(p) => p.parse::<f64>().unwrap_or(0.0) / 100.0 * if user { side } else { 1.0 },
                None => unit(v).unwrap_or(usual),
            })
        };
        let (w, h) = (area.width().max(1e-9), area.height().max(1e-9));
        // To shares of the box, which is what a board's gradient is in.
        let to = if user {
            Affine::scale_non_uniform(1.0 / w, 1.0 / h)
                * Affine::translate(-area.origin().to_vec2())
                * own_way
        } else {
            own_way
        };
        if own.tag_name().name() == "linearGradient"
            || chain
                .iter()
                .any(|e| e.tag_name().name() == "linearGradient")
        {
            let a = to * Point::new(place("x1", 0.0, w), place("y1", 0.0, h));
            let b = to
                * Point::new(
                    place("x2", if user { w } else { 1.0 }, w),
                    place("y2", 0.0, h),
                );
            let way = b - a;
            let long = way.hypot();
            if long < 1e-9 {
                return None;
            }
            let dir = way / long;
            let reach = dir.x.abs() * 0.5 + dir.y.abs() * 0.5;
            // A board's goes over the whole box, so the stops move to where they are
            // on it.
            let on = |p: Point| (p - Point::new(0.5, 0.5)).dot(dir) / reach * 0.5 + 0.5;
            let (from, end) = (on(a), on(b));
            place_stops(&mut stops, from, end);
            return Some(Gradient {
                sweep: Sweep::Linear,
                angle: dir.atan2().to_degrees(),
                stops,
                ..Gradient::between(Ink::Own(Rgba::BLACK), Ink::Own(Rgba::BLACK))
            });
        }
        let half = |side: f64| if user { side / 2.0 } else { 0.5 };
        let center = Point::new(place("cx", half(w), w), place("cy", half(h), h));
        let radius = place("r", half(w.max(h)), w.max(h));
        let at = to * center;
        let edge = to * (center + Vec2::new(radius, 0.0)) - at;
        let reach = Vec2::new(edge.x * w, edge.y * h).hypot() * 2.0 / w.max(h);
        Some(Gradient {
            sweep: Sweep::Radial,
            center: (at.x, at.y),
            radius: reach.max(1e-6),
            stops,
            ..Gradient::between(Ink::Own(Rgba::BLACK), Ink::Own(Rgba::BLACK))
        })
    }
}

fn through(path: &BezPath, winding: Winding) -> Shape {
    Shape::Path {
        subs: Sub::all_of(path),
        winding,
    }
}

/// Keeps eight of many stops, the first and the last with them.
fn thin_out(stops: &mut Vec<Stop>) {
    let last = stops.len() - 1;
    let most = crate::paint::MOST_STOPS - 1;
    *stops = (0..=most)
        .map(|i| stops[i * last / most].duplicate())
        .collect();
}

/// Moves stops that were from 0 to 1 of a line to where they are when its ends are at
/// `from` and `to` of the box.
fn place_stops(stops: &mut [Stop], from: f64, to: f64) {
    let ramp: Vec<(f64, Rgba)> = stops
        .iter()
        .map(|s| {
            let color = match &s.ink {
                Ink::Own(c) => *c,
                Ink::Named(..) => Rgba::BLACK,
            };
            (from + (to - from) * s.at, color)
        })
        .collect();
    let color = |at: f64| {
        let next = ramp.iter().position(|(t, _)| *t >= at);
        match next {
            None => ramp[ramp.len() - 1].1,
            Some(0) => ramp[0].1,
            Some(i) => {
                let ((a, x), (b, y)) = (ramp[i - 1], ramp[i]);
                x.mixed(y, (at - a) / (b - a).max(1e-9))
            }
        }
    };
    for (stop, (at, _)) in stops.iter_mut().zip(&ramp) {
        let held = at.clamp(0.0, 1.0);
        stop.ink = Ink::Own(color(held));
        stop.at = held;
    }
}

/// The number in an attribute, for a test or a drop on the window to look at.
#[must_use]
pub fn is_svg(text: &str) -> bool {
    let start = text.trim_start();
    f64::from_str(start).is_err()
        && (start.starts_with("<svg") || start.starts_with("<?xml") && start.contains("<svg"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster;

    fn evaluator() -> Evaluator {
        Evaluator::new(Arc::default())
    }

    fn read_in(text: &str) -> (Document, Board, Vec<String>) {
        let mut document = Document::default();
        let (board, left) = read(&mut document, text, "A", &mut evaluator()).unwrap();
        (document, board, left)
    }

    const PICTURE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="10 10 100 50" >
<title>A picture</title>
<style>.red { fill: #f00; stroke: none } #dot { opacity: .5 }</style>
<defs>
  <linearGradient id="a" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="black"/><stop offset="100%" stop-color="white"/></linearGradient>
  <linearGradient id="b" href="#a" gradientUnits="userSpaceOnUse" x1="60" x2="85" y1="0" y2="0"/>
  <clipPath id="c"><rect x="60" y="10" width="25" height="50"/></clipPath>
</defs>
<g transform="translate(10 10)">
  <rect class="red" x="5" y="5" width="20" height="20" rx="4"/>
  <circle id="dot" cx="15" cy="35" r="5" style="fill: rgb(0, 0, 255)"/>
</g>
<rect x="60" y="10" width="50" height="50" fill="url(#b)" clip-path="url(#c)"/>
<path d="M40 20h10" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
<text x="1" y="1">Hi</text>
</svg>"##;

    #[test]
    fn a_picture_comes_in_as_shapes() {
        let (_, board, left) = read_in(PICTURE);
        assert_eq!((board.width, board.height), (100.0, 50.0));
        assert_eq!(board.name, "A picture");
        assert_eq!(left, ["text"]);
        assert_eq!(board.nodes.len(), 3);
        let group = board.nodes[0].children();
        let Some(Shape::Rect { rect, radii, .. }) = group[0].shape() else {
            panic!("a rectangle");
        };
        assert_eq!((*rect, radii[0]), (Rect::new(5.0, 5.0, 25.0, 25.0), 4.0));
        assert_eq!(group[0].fill, Paint::Flat(Ink::Own(Rgba::rgb(255, 0, 0))));
        assert!((group[1].opacity - 0.5).abs() < 1e-9);
        assert_eq!(group[1].name, "dot");
        let Body::Group { joint, nodes } = &board.nodes[1].body else {
            panic!("a clip");
        };
        assert_eq!(*joint, Joint::Mask);
        let Paint::Gradient(g) = &nodes[1].fill else {
            panic!("a gradient");
        };
        assert_eq!((g.stops[0].at, g.stops[1].at), (0.0, 0.5));
        let line = board.nodes[2].stroke.as_ref().unwrap();
        assert_eq!(line.paint, Paint::Flat(Ink::Named("ink".into(), 255)));
    }

    /// How far two pictures are from each other, as a share of all there could be.
    fn far(a: &raster::Picture, b: &raster::Picture) -> f64 {
        let sum: u64 = a
            .rgba
            .iter()
            .zip(&b.rgba)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        #[allow(clippy::cast_precision_loss, reason = "a small picture")]
        let share = sum as f64 / (a.rgba.len() as f64 * 255.0);
        share
    }

    #[test]
    fn what_goes_out_and_comes_back_looks_the_same() {
        let (document, board, _) = read_in(PICTURE);
        let options = raster::Options {
            scale: 4.0,
            dark: false,
            ground: true,
        };
        let own = raster::draw(&document, &board, &mut evaluator(), options);
        let text = write(&document, &board, &mut evaluator(), Options::default());
        let (document, board, left) = read_in(&text);
        assert!(left.is_empty(), "{left:?}");
        let back = raster::draw(&document, &board, &mut evaluator(), options);
        assert!(far(&own, &back) < 0.002, "{}\n{text}", far(&own, &back));
    }

    #[test]
    fn a_conic_ramp_and_one_along_a_line_are_drawn_in_parts() {
        let (mut document, mut board, _) = read_in(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 40"><circle cx="20" cy="20" r="15"/></svg>"#,
        );
        let ramp = |sweep| {
            Paint::Gradient(Gradient {
                sweep,
                ..Gradient::between(Ink::Own(Rgba::BLACK), Ink::Own(Rgba::rgb(255, 80, 0)))
            })
        };
        let id = board.nodes[0].id;
        board.change(id, |n| {
            n.fill = ramp(Sweep::Conic);
            n.stroke = Some(Stroke {
                paint: ramp(Sweep::Along),
                ..Stroke::new(Ink::Own(Rgba::BLACK), 4.0)
            });
        });
        let options = raster::Options {
            scale: 4.0,
            dark: false,
            ground: true,
        };
        let own = raster::draw(&document, &board, &mut evaluator(), options);
        let text = write(&document, &board, &mut evaluator(), Options::default());
        let (board, _) = read(&mut document, &text, "A", &mut evaluator()).unwrap();
        let back = raster::draw(&document, &board, &mut evaluator(), options);
        assert!(far(&own, &back) < 0.01, "{}", far(&own, &back));
    }
}
