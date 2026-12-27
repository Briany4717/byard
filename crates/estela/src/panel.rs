//! The attributes of what is chosen, as rows the views draw and a hand changes.
//!
//! Each number, colour and choice has a key, `x`, `fill.stop.0.color` or
//! `effect.1.count`, which is all the views know of it: they show what [`read`] gives
//! and send what is typed or dragged back to [`write()`]. So a new attribute is a row
//! here, and nothing in byld.

use std::sync::Arc;

use estela_core::doc::{Board, Body, Id, Joint, Node, Role, Trace};
use estela_core::effect::{Effect, Kind, SPECS};
use estela_core::geom::{Cap, Join, Winding};
use estela_core::motion::REST;
use estela_core::ops;
use estela_core::paint::{Gradient, Ink, Paint, Rgba, Side, Stroke, Sweep};
use estela_core::shape::{Align, Face, Shape, Tie};
use estela_core::write::number;
use kurbo::{Affine, Rect, Vec2};

use crate::studio::{self, Inner};

/// Everything the panel shows.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct Panel {
    /// What is chosen, in a word or two.
    pub title: String,
    /// What else to say of it.
    pub note: String,
    /// Its icon.
    pub icon: String,
    /// Whether it is about a board and not about something on it.
    pub board: bool,
    /// Whether its name can be changed.
    pub named: bool,
    /// Its parts.
    pub groups: Vec<Group>,
}

/// A part of the panel under a name.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct Group {
    /// What it is.
    pub id: String,
    /// Its name.
    pub title: String,
    /// What it holds.
    pub rows: Vec<Row>,
}

/// A row of the panel.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct Row {
    /// What it changes.
    pub key: String,
    /// Its name.
    pub label: String,
    /// How it is drawn: `numbers`, `choice`, `menu`, `switch`, `text`, `paint`,
    /// `actions` or `effect`.
    pub kind: String,
    /// What it is, for a choice, a text or a paint.
    pub value: String,
    /// Whether it is on, for a switch or an effect.
    pub on: bool,
    /// Its numbers.
    pub cells: Vec<Cell>,
    /// What it may be, or what can be done.
    pub options: Vec<Choice>,
    /// The colours of a paint, from its first.
    pub stops: Vec<StopRow>,
}

/// A number.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct Cell {
    /// What it changes.
    pub key: String,
    /// Its name, in a letter or a word.
    pub label: String,
    /// What it is, as it is read. Empty for several that are not the same.
    pub shown: String,
    /// What a pixel of a drag changes it by.
    pub step: f64,
}

/// Something to choose, or to do.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Choice {
    /// Its word.
    pub key: String,
    /// Its name.
    pub name: String,
    /// Its icon, or nothing.
    pub icon: String,
    /// What it does.
    pub says: String,
}

/// A colour of a paint.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct StopRow {
    /// Where on the ramp it is, from 0 to 1.
    pub at: f64,
    /// Its colour, whole.
    pub color: i64,
    /// How much of it is seen, from 0 to 100.
    pub alpha: f64,
    /// Its name in the document, or its number.
    pub name: String,
    /// Whether that is a name.
    pub named: bool,
    /// Which colour of the round it is, in degrees.
    pub hue: f64,
    /// How strong it is, from 0 to 1.
    pub full: f64,
    /// How light it is, from 0 to 1.
    pub light: f64,
}

/// `c` with no alpha, as a view takes a colour.
#[must_use]
pub fn whole(c: Rgba) -> i64 {
    (i64::from(c.r) << 16) | (i64::from(c.g) << 8) | i64::from(c.b)
}

fn hex(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

/// `c` as the field of colours takes it, with its `name` when it is one of the
/// document's.
#[must_use]
pub fn color_row(c: Rgba, name: Option<String>) -> StopRow {
    let [hue, full, light] = c.hsv();
    StopRow {
        at: 0.0,
        color: whole(c),
        alpha: (f64::from(c.a) / 2.55).round(),
        named: name.is_some(),
        name: name.unwrap_or_else(|| hex(c)),
        hue,
        full,
        light,
    }
}

/// A colour as it is typed, `#2E9BFF` or `2e9bff`, or as the field of colours has it,
/// `hsv 210 0.8 1`.
#[must_use]
pub fn color(text: &str) -> Option<Rgba> {
    let text = text.trim();
    if let Some(parts) = text.strip_prefix("hsv ") {
        let mut n = parts.split_whitespace().map(|p| p.parse::<f64>().ok());
        let (h, s, v) = (n.next()??, n.next()??, n.next()??);
        let fine = [h, s, v].iter().all(|v| v.is_finite());
        return fine.then(|| Rgba::from_hsv([h, s.clamp(0.0, 1.0), v.clamp(0.0, 1.0)], 255));
    }
    let hex = text.strip_prefix('#').unwrap_or(text);
    Rgba::parse(&format!("#{hex}"))
}

fn cell(key: impl Into<String>, label: &str, value: Option<f64>, step: f64) -> Cell {
    Cell {
        key: key.into(),
        label: label.into(),
        shown: value.map_or_else(String::new, |v| number(v, 2)),
        step,
    }
}

fn numbers(label: &str, cells: Vec<Cell>) -> Row {
    Row {
        key: cells
            .first()
            .map(|c| studio::text(&c.key))
            .unwrap_or_default(),
        label: label.into(),
        kind: "numbers".into(),
        cells,
        ..Row::default()
    }
}

fn choice(key: impl Into<String>, label: &str, value: &str, of: &[(&str, &str, &str)]) -> Row {
    Row {
        key: key.into(),
        label: label.into(),
        kind: if of.len() > 4 { "menu" } else { "choice" }.into(),
        value: value.into(),
        options: options(of),
        ..Row::default()
    }
}

fn options(of: &[(&str, &str, &str)]) -> Vec<Choice> {
    of.iter()
        .map(|(key, name, icon)| Choice {
            key: (*key).into(),
            name: (*name).into(),
            icon: (*icon).into(),
            says: String::new(),
        })
        .collect()
}

fn switch(key: &str, label: &str, on: bool) -> Row {
    Row {
        key: key.into(),
        label: label.into(),
        kind: "switch".into(),
        on,
        ..Row::default()
    }
}

fn text(key: &str, label: &str, value: &str) -> Row {
    Row {
        key: key.into(),
        label: label.into(),
        kind: "text".into(),
        value: value.into(),
        ..Row::default()
    }
}

fn group(id: &str, title: &str, rows: Vec<Row>) -> Group {
    Group {
        id: id.into(),
        title: title.into(),
        rows,
    }
}

/// What every one of `nodes` has, when it is the same.
fn same<T: PartialEq>(nodes: &[Arc<Node>], of: impl Fn(&Node) -> T) -> Option<T> {
    let first = of(nodes.first()?);
    nodes.iter().all(|n| of(n) == first).then_some(first)
}

/// The nodes under `ids` that have a paint of their own: a group that is no one shape
/// has none, and what it holds has.
fn painted(nodes: &[Arc<Node>], out: &mut Vec<Arc<Node>>) {
    for node in nodes {
        match &node.body {
            Body::Group { nodes, joint } if !joint.is_one() => painted(nodes, out),
            _ => out.push(Arc::clone(node)),
        }
    }
}

const JOINTS: [(&str, &str, &str); 8] = [
    ("none", "Together", ""),
    ("union", "Union", ""),
    ("subtract", "Subtract", ""),
    ("intersect", "Intersect", ""),
    ("exclude", "Exclude", ""),
    ("melt", "Melt", ""),
    ("blend", "Blend", ""),
    ("mask", "Mask", ""),
];

/// The panel for what is chosen now.
pub fn read(inner: &mut Inner) -> Panel {
    if !inner.open {
        return Panel::default();
    }
    let Some(board) = inner.session.seen() else {
        return Panel::default();
    };
    let nodes: Vec<Arc<Node>> = inner
        .session
        .view
        .chosen
        .iter()
        .filter_map(|id| board.node(*id).cloned())
        .collect();
    if nodes.is_empty() {
        return of_board(inner);
    }
    let one = (nodes.len() == 1).then(|| Arc::clone(&nodes[0]));
    let mut groups = Vec::new();
    if inner.session.view.bent != 0 && !inner.session.view.knots.is_empty() {
        groups.extend(of_knots(inner));
    }
    groups.push(of_place(inner, &nodes));
    if let Some(shape) = one.as_ref().and_then(|n| n.shape()) {
        groups.extend(of_shape(shape));
    }
    if let Some(Body::Group { joint, .. }) = one.as_ref().map(|n| &n.body) {
        let mut rows = vec![choice("joint", "Put together", joint.name(), &JOINTS)];
        match joint {
            Joint::Melt(r) => rows.push(numbers(
                "Radius",
                vec![cell("joint.radius", "", Some(*r), 0.25)],
            )),
            Joint::Blend(n) => rows.push(numbers(
                "Steps",
                vec![cell("joint.steps", "", Some(f64::from(*n)), 0.1)],
            )),
            _ => {}
        }
        groups.push(group("joint", "Group", rows));
    }
    if board.icon {
        let role = same(&nodes, |n| n.role).map_or("", Role::name);
        groups.push(group(
            "icon",
            "In the icon",
            vec![choice(
                "role",
                "Part",
                role,
                &[
                    ("line", "Line", ""),
                    ("drop", "Drop", ""),
                    ("joined", "Joined", ""),
                    ("inside", "Inside", ""),
                ],
            )],
        ));
    }
    groups.push(of_look(inner, &nodes));
    groups.push(of_effects(&nodes));
    if !board.motion.poses.is_empty() {
        let late = same(&nodes, |n| (n.delay * 100.0).to_bits()).map(f64::from_bits);
        groups.push(group(
            "motion",
            "Between poses",
            vec![numbers("Late by", vec![cell("delay", "%", late, 0.5)])],
        ));
    }
    let (title, icon) = match &one {
        Some(n) => (studio::text(&n.name), crate::layers::icon_of(n).into()),
        None => (format!("{} chosen", nodes.len()), "layers".to_string()),
    };
    Panel {
        title,
        note: one.as_ref().map_or_else(String::new, |n| kind_of(n).into()),
        icon,
        board: false,
        named: one.is_some(),
        groups,
    }
}

/// What a node is, for a person.
#[must_use]
pub fn kind_of(node: &Node) -> &'static str {
    match &node.body {
        Body::Group { joint, .. } => match joint {
            Joint::None => "Group",
            Joint::Union => "Union",
            Joint::Subtract => "Subtraction",
            Joint::Intersect => "Intersection",
            Joint::Exclude => "Exclusion",
            Joint::Melt(_) => "Melted shape",
            Joint::Blend(_) => "Blend",
            Joint::Mask => "Mask",
        },
        Body::Shape(shape) => match shape {
            Shape::Rect { .. } => "Rectangle",
            Shape::Ellipse { .. } => "Ellipse",
            Shape::Ngon { inner, .. } if *inner < 0.999 => "Star",
            Shape::Ngon { .. } => "Polygon",
            Shape::Lobes { .. } => "Lobes",
            Shape::Tear { .. } => "Drop",
            Shape::Path { .. } => "Path",
            Shape::Text(_) => "Text",
        },
    }
}

fn of_place(inner: &mut Inner, nodes: &[Arc<Node>]) -> Group {
    let bounds = inner.session.chosen_bounds();
    let size = inner.session.frame().map(|(r, way)| {
        let [xx, yx, xy, yy, ..] = way.as_coeffs();
        (r.width() * xx.hypot(yx), r.height() * xy.hypot(yy))
    });
    let icon = inner.session.board().is_some_and(|b| b.icon);
    let step = if icon { 0.05 } else { 1.0 };
    let turn = same(nodes, |n| n.turn.to_bits()).map(f64::from_bits);
    let mut rows = vec![
        numbers(
            "Position",
            vec![
                cell("x", "X", bounds.map(|b| b.x0), step),
                cell("y", "Y", bounds.map(|b| b.y0), step),
            ],
        ),
        numbers(
            "Size",
            vec![
                cell("w", "W", size.map(|s| s.0), step),
                cell("h", "H", size.map(|s| s.1), step),
            ],
        ),
        numbers("Turn", vec![cell("turn", "°", turn, 1.0)]),
    ];
    let boxes = nodes.iter().map(|n| match n.shape() {
        Some(Shape::Rect {
            rect,
            radii,
            smooth,
        }) => {
            // No corner is rounder than its box has room for.
            let most = rect.width().min(rect.height()).abs() / 2.0;
            Some((radii.map(|r| r.min(most)), *smooth))
        }
        _ => None,
    });
    let boxes: Option<Vec<_>> = boxes.collect();
    if let Some(boxes) = boxes.filter(|b| !b.is_empty()) {
        let step = step / 2.0;
        let same = |of: &dyn Fn(&Corners) -> f64| {
            let first = of(&boxes[0]);
            let alike = boxes.iter().all(|b| (of(b) - first).abs() < 1e-9);
            alike.then_some(first)
        };
        let each: [Option<f64>; 4] = std::array::from_fn(|i| same(&|(radii, _)| radii[i]));
        let all = each[0].filter(|r| each.iter().all(|e| *e == Some(*r)));
        rows.push(numbers(
            "Corners",
            vec![
                cell("corner", "all", all, step),
                cell("smooth", "soft", same(&|(_, smooth)| smooth * 100.0), 1.0),
            ],
        ));
        let keys = ["corner.0", "corner.1", "corner.2", "corner.3"];
        let cells = keys.into_iter().zip(each);
        rows.push(numbers(
            "Each of them",
            cells.map(|(key, r)| cell(key, "", r, step)).collect(),
        ));
    }
    group("place", "Place", rows)
}

/// The radii of a box's corners, and how softly they go round.
type Corners = ([f64; 4], f64);

fn of_shape(shape: &Shape) -> Option<Group> {
    let n = |v: u32| Some(f64::from(v));
    let rows = match shape {
        Shape::Rect { .. } => return None,
        Shape::Ellipse {
            start, sweep, hole, ..
        } => vec![
            numbers(
                "Arc",
                vec![
                    cell("start", "from", Some(*start), 1.0),
                    cell("sweep", "round", Some(*sweep), 1.0),
                ],
            ),
            numbers("Hole", vec![cell("hole", "%", Some(hole * 100.0), 0.5)]),
        ],
        Shape::Ngon {
            n: count,
            corner,
            inner,
            notch,
            ..
        } => vec![
            numbers("Points", vec![cell("count", "", n(*count), 0.1)]),
            numbers("Star", vec![cell("inner", "%", Some(inner * 100.0), 0.5)]),
            numbers(
                "Corners",
                vec![
                    cell("corner", "out", Some(*corner), 0.25),
                    cell("notch", "in", Some(*notch), 0.25),
                ],
            ),
        ],
        Shape::Lobes {
            n: count, depth, ..
        } => vec![
            numbers("Waves", vec![cell("count", "", n(*count), 0.1)]),
            numbers("Depth", vec![cell("depth", "%", Some(depth * 100.0), 0.25)]),
        ],
        Shape::Tear { tip, .. } => vec![numbers(
            "Tip",
            vec![cell("tip", "%", Some(tip * 100.0), 0.5)],
        )],
        Shape::Path { subs, winding } => {
            if subs.len() < 2 {
                return None;
            }
            let value = match winding {
                Winding::EvenOdd => "even_odd",
                Winding::NonZero => "non_zero",
            };
            vec![choice(
                "winding",
                "Overlaps",
                value,
                &[("non_zero", "Filled", ""), ("even_odd", "Holes", "")],
            )]
        }
        Shape::Text(t) => vec![
            text("text", "Text", &t.text),
            numbers(
                "Size",
                vec![
                    cell("text.size", "px", Some(t.size), 0.5),
                    cell("text.weight", "wght", Some(t.weight), 2.0),
                ],
            ),
            choice(
                "text.face",
                "Face",
                if t.face == Face::Mono { "mono" } else { "sans" },
                &[("sans", "Sans", ""), ("mono", "Mono", "")],
            ),
            choice(
                "text.align",
                "Align",
                match t.align {
                    Align::Start => "start",
                    Align::Center => "center",
                    Align::End => "end",
                },
                &[
                    ("start", "Left", ""),
                    ("center", "Centre", ""),
                    ("end", "Right", ""),
                ],
            ),
        ],
    };
    let title = match shape {
        Shape::Text(_) => "Text",
        Shape::Ellipse { .. } => "Ellipse",
        Shape::Ngon { .. } => "Polygon",
        Shape::Lobes { .. } => "Lobes",
        Shape::Tear { .. } => "Drop",
        _ => "Path",
    };
    Some(group("shape", title, rows))
}

fn of_knots(inner: &mut Inner) -> Option<Group> {
    let (subs, way) = crate::sheet::tools::bent(inner)?;
    let view = &inner.session.view;
    let knots: Vec<_> = view
        .knots
        .iter()
        .filter_map(|(s, k)| subs.get(*s)?.knots.get(*k).copied())
        .collect();
    let first = *knots.first()?;
    let at = way * first.at;
    let one = knots.len() == 1;
    let tie = knots
        .iter()
        .all(|k| k.tie == first.tie)
        .then_some(match first.tie {
            Tie::Corner => "corner",
            Tie::Smooth => "smooth",
            Tie::Even => "even",
        });
    let round = knots
        .iter()
        .all(|k| (k.round - first.round).abs() < 1e-9)
        .then_some(first.round);
    let step = if inner.session.board().is_some_and(|b| b.icon) {
        0.05
    } else {
        1.0
    };
    Some(group(
        "knots",
        if one { "Point" } else { "Points" },
        vec![
            numbers(
                "Position",
                vec![
                    cell("knot.x", "X", one.then_some(at.x), step),
                    cell("knot.y", "Y", one.then_some(at.y), step),
                ],
            ),
            choice(
                "knot.tie",
                "Handles",
                tie.unwrap_or(""),
                &[
                    ("corner", "Corner", ""),
                    ("smooth", "Smooth", ""),
                    ("even", "Even", ""),
                ],
            ),
            numbers("Round", vec![cell("knot.round", "", round, step / 2.0)]),
        ],
    ))
}

fn paint_row(inner: &Inner, key: &str, label: &str, paint: Option<&Paint>) -> Row {
    let document = inner.session.document();
    let dark = inner.looks.dark;
    let stop = |ink: &Ink, at: f64| {
        let name = match ink {
            Ink::Named(name, _) => Some(studio::text(name)),
            Ink::Own(_) => None,
        };
        StopRow {
            at,
            ..color_row(document.color(ink, dark), name)
        }
    };
    let (value, stops, cells) = match paint {
        None => ("mixed", Vec::new(), Vec::new()),
        Some(Paint::None) => ("none", Vec::new(), Vec::new()),
        Some(Paint::Flat(ink)) => ("flat", vec![stop(ink, 0.0)], Vec::new()),
        Some(Paint::Gradient(g)) => {
            let k = |s: &str| format!("{key}.{s}");
            let middle = || {
                vec![
                    cell(k("cx"), "X %", Some(g.center.0 * 100.0), 0.5),
                    cell(k("cy"), "Y %", Some(g.center.1 * 100.0), 0.5),
                ]
            };
            let cells = match g.sweep {
                Sweep::Linear => vec![cell(k("angle"), "°", Some(g.angle), 1.0)],
                Sweep::Radial => {
                    let mut cells = middle();
                    cells.push(cell(k("radius"), "R %", Some(g.radius * 100.0), 0.5));
                    cells
                }
                Sweep::Conic => {
                    let mut cells = middle();
                    cells.push(cell(k("angle"), "°", Some(g.angle), 1.0));
                    cells
                }
                Sweep::Along => Vec::new(),
            };
            let stops = g.stops.iter().map(|s| stop(&s.ink, s.at)).collect();
            (g.sweep.name(), stops, cells)
        }
    };
    let mut of = vec![
        ("none", "None", ""),
        ("flat", "Flat", ""),
        ("linear", "Linear", ""),
        ("radial", "Radial", ""),
        ("conic", "Conic", ""),
    ];
    if key == "stroke" {
        of.push(("along", "Along", ""));
    }
    Row {
        key: key.into(),
        label: label.into(),
        kind: "paint".into(),
        value: value.into(),
        on: value != "none",
        cells,
        options: options(&of),
        stops,
    }
}

fn same_paint<'a>(nodes: &'a [Arc<Node>], of: fn(&'a Node) -> &'a Paint) -> Option<&'a Paint> {
    let first = of(nodes.first()?);
    nodes.iter().all(|n| of(n) == first).then_some(first)
}

fn node_line(n: &Node) -> &Paint {
    n.stroke.as_ref().map_or(&Paint::None, |s| &s.paint)
}

fn of_look(inner: &Inner, nodes: &[Arc<Node>]) -> Group {
    let mut all = Vec::new();
    painted(nodes, &mut all);
    let fill = same_paint(&all, |n| &n.fill);
    let mut rows = vec![paint_row(inner, "fill", "Fill", fill)];
    let line = same_paint(&all, node_line);
    rows.push(paint_row(inner, "stroke", "Line", line));
    let strokes: Vec<&Stroke> = all.iter().filter_map(|n| n.stroke.as_ref()).collect();
    if let Some(first) = strokes.first().copied() {
        let every = |f: &dyn Fn(&Stroke) -> bool| strokes.iter().all(|s| f(s));
        let icon = inner.session.board().is_some_and(|b| b.icon);
        let step = if icon { 0.01 } else { 0.25 };
        rows.push(numbers(
            "Width",
            vec![cell(
                "stroke.width",
                "",
                every(&|s| (s.width - first.width).abs() < 1e-9).then_some(first.width),
                step,
            )],
        ));
        let word = |same: bool, name: &'static str| if same { name } else { "" };
        rows.push(choice(
            "stroke.cap",
            "Ends",
            word(
                every(&|s| s.cap == first.cap),
                estela_core::format::cap_name(first.cap),
            ),
            &[
                ("round", "Round", ""),
                ("butt", "Flat", ""),
                ("square", "Square", ""),
            ],
        ));
        rows.push(choice(
            "stroke.join",
            "Corners",
            word(
                every(&|s| s.join == first.join),
                estela_core::format::join_name(first.join),
            ),
            &[
                ("round", "Round", ""),
                ("miter", "Sharp", ""),
                ("bevel", "Cut", ""),
            ],
        ));
        rows.push(choice(
            "stroke.side",
            "Drawn",
            word(
                every(&|s| s.side == first.side),
                estela_core::format::side_name(first.side),
            ),
            &[
                ("inside", "Inside", ""),
                ("center", "Centre", ""),
                ("outside", "Outside", ""),
            ],
        ));
        let (on, off) = first.dash.unwrap_or_default();
        let same = every(&|s| s.dash == first.dash);
        let mut cells = vec![
            cell("stroke.dash", "on", same.then_some(on), step * 2.0),
            cell("stroke.gap", "off", same.then_some(off), step * 2.0),
        ];
        if first.dash.is_some() {
            cells.push(cell(
                "stroke.offset",
                "shift",
                Some(first.offset),
                step * 2.0,
            ));
        }
        rows.push(numbers("Dashes", cells));
    }
    let opacity = same(nodes, |n| n.opacity.to_bits()).map(|b| f64::from_bits(b) * 100.0);
    let glow = same(nodes, |n| n.glow.to_bits()).map(f64::from_bits);
    rows.push(numbers("Seen", vec![cell("opacity", "%", opacity, 0.5)]));
    rows.push(numbers("Glow", vec![cell("glow", "", glow, 0.5)]));
    group("look", "Paint", rows)
}

fn of_effects(nodes: &[Arc<Node>]) -> Group {
    let mut rows = Vec::new();
    let same_kinds = same(nodes, |n| {
        n.effects.iter().map(|e| e.kind).collect::<Vec<_>>()
    });
    if let (Some(_), Some(first)) = (same_kinds, nodes.first()) {
        for (i, effect) in first.effects.iter().enumerate() {
            let spec = effect.kind.spec();
            rows.push(Row {
                key: format!("effect.{i}"),
                label: spec.name.into(),
                kind: "effect".into(),
                value: spec.says.into(),
                on: effect.on,
                ..Row::default()
            });
            let mut cells: Vec<Cell> = Vec::new();
            for (k, field) in spec.fields.iter().enumerate() {
                let value = same(nodes, |n| n.effects[i].values[k].to_bits()).map(f64::from_bits);
                cells.push(cell(
                    format!("effect.{i}.{}", field.key),
                    field.name,
                    value,
                    field.step,
                ));
            }
            rows.push(Row {
                kind: "fields".into(),
                ..numbers("", cells)
            });
        }
    }
    rows.push(Row {
        key: "effect.add".into(),
        label: "Add an effect".into(),
        kind: "adds".into(),
        options: SPECS
            .iter()
            .map(|s| Choice {
                key: s.key.into(),
                name: s.name.into(),
                icon: String::new(),
                says: s.says.into(),
            })
            .collect(),
        ..Row::default()
    });
    group("effects", "Effects", rows)
}

fn of_board(inner: &Inner) -> Panel {
    let Some(board) = inner.session.board() else {
        return Panel::default();
    };
    let family = inner.session.document().family;
    let mut groups = vec![group(
        "board",
        "Board",
        vec![
            numbers(
                "Size",
                vec![
                    cell("board.w", "W", Some(board.width), 1.0),
                    cell("board.h", "H", Some(board.height), 1.0),
                ],
            ),
            paint_row(inner, "ground", "Ground", Some(&board.ground)),
            text("board.group", "Section", &board.group),
            switch("board.icon", "Is an icon", board.icon),
        ],
    )];
    if board.icon {
        groups.push(group(
            "family",
            "Every icon here",
            vec![
                numbers(
                    "Line",
                    vec![cell("family.stroke", "wide", Some(family.stroke), 0.01)],
                ),
                numbers(
                    "Joins",
                    vec![cell("family.melt", "round", Some(family.melt), 0.01)],
                ),
                numbers(
                    "Drop",
                    vec![cell("family.moat", "apart", Some(family.moat), 0.01)],
                ),
            ],
        ));
    }
    let s = board.symmetry;
    groups.push(group(
        "symmetry",
        "Draw round the middle",
        vec![
            numbers(
                "Times",
                vec![cell(
                    "symmetry.around",
                    "",
                    Some(f64::from(s.around.max(1))),
                    0.1,
                )],
            ),
            switch("symmetry.mirror", "Mirrored", s.mirror),
        ],
    ));
    groups.push(group(
        "sheet",
        "Sheet",
        vec![
            numbers(
                "Grid",
                vec![cell("grid.step", "every", Some(inner.looks.step), 0.25)],
            ),
            switch("grid.snap", "Settle on it", inner.looks.snap_grid),
        ],
    ));
    if let Some(trace) = &board.trace {
        groups.push(of_trace(inner, board, trace));
    }
    Panel {
        title: studio::text(&board.name),
        note: if board.icon { "Icon" } else { "Board" }.into(),
        icon: if board.icon { "design" } else { "image" }.into(),
        board: true,
        named: true,
        groups,
    }
}

fn of_trace(inner: &Inner, board: &Board, trace: &Trace) -> Group {
    let step = if board.icon { 0.05 } else { 1.0 };
    let mut rows = Vec::new();
    if let Some(why) = inner.untraced(trace) {
        rows.push(Row {
            key: "trace.missing".into(),
            label: "Missing".into(),
            kind: "note".into(),
            value: studio::text(why),
            ..Row::default()
        });
    }
    rows.push(numbers(
        "Position",
        vec![
            cell("trace.x", "X", Some(trace.x), step),
            cell("trace.y", "Y", Some(trace.y), step),
        ],
    ));
    rows.push(numbers(
        "Size",
        vec![
            cell("trace.width", "W", Some(trace.width), step),
            cell("trace.height", "H", Some(trace.height), step),
        ],
    ));
    rows.push(numbers(
        "Seen",
        vec![cell("trace.opacity", "%", Some(trace.opacity * 100.0), 0.5)],
    ));
    rows.push(switch("trace.hidden", "Hidden", trace.hidden));
    rows.push(switch("trace.locked", "Locked", trace.locked));
    rows.push(Row {
        key: "trace.remove".into(),
        label: "Remove".into(),
        kind: "actions".into(),
        options: vec![Choice {
            key: "trace.remove".into(),
            name: "Remove".into(),
            icon: "delete".into(),
            says: "Take the picture to trace away".into(),
        }],
        ..Row::default()
    });
    group("trace", "Picture to trace", rows)
}

/// What a person typed as a number: one, or a sum of them. `24*2+1` is one too.
#[must_use]
pub fn sum(text: &str) -> Option<f64> {
    struct Reader<'a> {
        left: std::iter::Peekable<std::str::Chars<'a>>,
        deep: u32,
    }
    impl Reader<'_> {
        fn space(&mut self) {
            while self.left.next_if(|c| c.is_whitespace()).is_some() {}
        }
        fn all(&mut self) -> Option<f64> {
            let mut value = self.part()?;
            loop {
                self.space();
                if self.left.next_if_eq(&'+').is_some() {
                    value += self.part()?;
                } else if self.left.next_if_eq(&'-').is_some() {
                    value -= self.part()?;
                } else {
                    return Some(value);
                }
            }
        }
        fn part(&mut self) -> Option<f64> {
            let mut value = self.one()?;
            loop {
                self.space();
                if self.left.next_if_eq(&'*').is_some() {
                    value *= self.one()?;
                } else if self.left.next_if_eq(&'/').is_some() {
                    value /= self.one()?;
                } else {
                    return Some(value);
                }
            }
        }
        fn one(&mut self) -> Option<f64> {
            self.space();
            if self.left.next_if_eq(&'-').is_some() {
                return self.one().map(|v| -v);
            }
            if self.left.next_if_eq(&'(').is_some() {
                self.deep += 1;
                if self.deep > 32 {
                    return None;
                }
                let value = self.all()?;
                self.space();
                self.left.next_if_eq(&')')?;
                self.deep -= 1;
                return Some(value);
            }
            let mut digits = String::new();
            while let Some(c) = self
                .left
                .next_if(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
            {
                digits.push(if c == ',' { '.' } else { c });
            }
            digits.parse().ok()
        }
    }
    let mut reader = Reader {
        left: text.chars().peekable(),
        deep: 0,
    };
    let value = reader.all()?;
    // A unit after it says nothing new.
    let rest: String = reader.left.collect();
    let unit = rest.trim();
    let known = matches!(unit, "" | "px" | "%" | "°" | "deg");
    (known && value.is_finite()).then_some(value)
}

/// Changes one of the numbers of a stroke, a shape or an effect by its key.
fn into_node(node: &mut Node, key: &str, value: f64) {
    match key {
        "opacity" => node.opacity = (value / 100.0).clamp(0.0, 1.0),
        "glow" => node.glow = value.max(0.0),
        "delay" => node.delay = (value / 100.0).clamp(0.0, 1.0),
        _ => {}
    }
    if let Some(stroke) = &mut node.stroke {
        match key {
            "stroke.width" => stroke.width = value.max(0.0),
            "stroke.dash" | "stroke.gap" => {
                let (on, off) = stroke.dash.unwrap_or_default();
                let now = if key == "stroke.dash" {
                    // The first number of a dash is of both.
                    (value.max(0.0), if off <= 0.0 { value } else { off })
                } else {
                    (if on <= 0.0 { value } else { on }, value.max(0.0))
                };
                stroke.dash = (now.0 + now.1 > 1e-6 && now.1 > 0.0).then_some(now);
            }
            "stroke.offset" => stroke.offset = value,
            _ => {}
        }
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "held to a few hundred"
    )]
    let count = |most: f64, least: f64| value.round().clamp(least, most) as u32;
    let share = (value / 100.0).clamp(0.0, 1.0);
    if let Body::Shape(shape) = &mut node.body {
        match (shape, key) {
            (Shape::Rect { smooth, .. }, "smooth") => *smooth = share,
            (Shape::Rect { rect, radii, .. }, _) if key.starts_with("corner") => {
                let most = rect.width().min(rect.height()).abs() / 2.0;
                let r = value.clamp(0.0, most);
                match key
                    .strip_prefix("corner.")
                    .and_then(|i| i.parse::<usize>().ok())
                {
                    Some(i) if i < 4 => radii[i] = r,
                    _ => *radii = [r; 4],
                }
            }
            (Shape::Ellipse { start, .. }, "start") => *start = value,
            (Shape::Ellipse { sweep, .. }, "sweep") => *sweep = value.clamp(-360.0, 360.0),
            (Shape::Ellipse { hole, .. }, "hole") => *hole = share.min(0.99),
            (Shape::Ngon { n, .. }, "count") => *n = count(200.0, 3.0),
            (Shape::Ngon { corner, .. }, "corner") => *corner = value.max(0.0),
            (Shape::Ngon { inner, .. }, "inner") => *inner = share.max(0.02),
            (Shape::Ngon { notch, .. }, "notch") => *notch = value.max(0.0),
            (Shape::Lobes { n, .. }, "count") => *n = count(60.0, 2.0),
            (Shape::Lobes { depth, .. }, "depth") => *depth = share.min(0.9),
            (Shape::Tear { tip, .. }, "tip") => *tip = share,
            (Shape::Text(t), "text.size") => t.size = value.clamp(0.1, 10_000.0),
            (Shape::Text(t), "text.weight") => t.weight = value.clamp(200.0, 900.0),
            _ => {}
        }
    }
    if let Body::Group { joint, .. } = &mut node.body {
        match (joint, key) {
            (Joint::Melt(r), "joint.radius") => *r = value.max(0.0),
            (Joint::Blend(n), "joint.steps") => *n = count(200.0, 0.0),
            _ => {}
        }
    }
    if let Some((i, field)) = key.strip_prefix("effect.").and_then(|k| k.split_once('.')) {
        let effect = i
            .parse::<usize>()
            .ok()
            .and_then(|i| node.effects.get_mut(i));
        if let Some(effect) = effect {
            effect.set(field, value);
        }
    }
}

/// Changes one of the words of a node by its key.
fn word_into(node: &mut Node, key: &str, value: &str) {
    let truth = value == "true";
    if let Some(stroke) = &mut node.stroke {
        match (key, value) {
            ("stroke.cap", "butt") => stroke.cap = Cap::Butt,
            ("stroke.cap", "square") => stroke.cap = Cap::Square,
            ("stroke.cap", _) => stroke.cap = Cap::Round,
            ("stroke.join", "miter") => stroke.join = Join::Miter,
            ("stroke.join", "bevel") => stroke.join = Join::Bevel,
            ("stroke.join", _) => stroke.join = Join::Round,
            ("stroke.side", "inside") => stroke.side = Side::Inside,
            ("stroke.side", "outside") => stroke.side = Side::Outside,
            ("stroke.side", _) => stroke.side = Side::Center,
            _ => {}
        }
    }
    if key == "role" {
        node.role = Role::named(value).unwrap_or_default();
    }
    match &mut node.body {
        Body::Group { joint, .. } if key == "joint" => {
            if let Some(new) = Joint::named(value) {
                *joint = new;
            }
        }
        Body::Shape(Shape::Path { winding, .. }) if key == "winding" => {
            *winding = if value == "even_odd" {
                Winding::EvenOdd
            } else {
                Winding::NonZero
            };
        }
        Body::Shape(Shape::Text(t)) => match (key, value) {
            ("text", _) => t.text = value.to_string(),
            ("text.face", "mono") => t.face = Face::Mono,
            ("text.face", _) => t.face = Face::Sans,
            ("text.align", "center") => t.align = Align::Center,
            ("text.align", "end") => t.align = Align::End,
            ("text.align", _) => t.align = Align::Start,
            _ => {}
        },
        _ => {}
    }
    if let Some(rest) = key.strip_prefix("effect.") {
        if rest == "add" {
            // `value` is the kind, and the middle is set by whoever adds it.
            return;
        }
        let (i, what) = rest.split_once('.').unwrap_or((rest, "on"));
        let Ok(i) = i.parse::<usize>() else { return };
        if i >= node.effects.len() {
            return;
        }
        match what {
            "on" => node.effects[i].on = truth,
            "remove" => {
                node.effects.remove(i);
            }
            "up" if i > 0 => node.effects.swap(i, i - 1),
            "down" if i + 1 < node.effects.len() => node.effects.swap(i, i + 1),
            _ => {}
        }
    }
}

/// A colour as a person writes it: its number, or the name of one of the document's.
fn ink(inner: &Inner, text: &str, alpha: f64) -> Option<Ink> {
    let text = text.trim();
    let named = inner
        .session
        .document()
        .palette
        .iter()
        .any(|s| s.name == text);
    if named {
        return Some(Ink::Named(text.into(), 255).at_alpha(alpha));
    }
    let hex = text.strip_prefix('#').unwrap_or(text);
    let own = Ink::Own(color(text)?);
    // One written with an alpha has said it.
    Some(if hex.len() == 8 || hex.len() == 4 {
        own
    } else {
        own.at_alpha(alpha)
    })
}

/// Changes a paint: `what` is `kind`, `angle`, `stop.0.color` and so on.
fn paint_into(paint: &mut Paint, what: &str, value: &str, new: Option<&Ink>) {
    let number = sum(value);
    match what {
        "kind" => {
            let first = paint.first().cloned();
            let first = first.unwrap_or_else(|| Ink::Named("azure".into(), 255));
            *paint = match value {
                "none" => Paint::None,
                "flat" => Paint::Flat(first),
                _ => {
                    let Some(sweep) = Sweep::named(value) else {
                        return;
                    };
                    if let Paint::Gradient(g) = std::mem::replace(paint, Paint::None) {
                        Paint::Gradient(Gradient { sweep, ..g })
                    } else {
                        // To one of the lights beside it, so it is seen at once.
                        let to = match &first {
                            Ink::Named(name, a) if &**name == "azure" => {
                                Ink::Named("violet".into(), *a)
                            }
                            Ink::Named(_, a) => Ink::Named("azure".into(), *a),
                            Ink::Own(c) => {
                                let [h, s, v] = c.hsv();
                                Ink::Own(Rgba::from_hsv([(h + 40.0) % 360.0, s, v], c.a))
                            }
                        };
                        Paint::Gradient(Gradient {
                            sweep,
                            ..Gradient::between(first, to)
                        })
                    }
                }
            };
        }
        "color" => {
            if let Some(ink) = new {
                match paint {
                    Paint::Gradient(g) => {
                        if let Some(s) = g.stops.first_mut() {
                            s.ink = ink.duplicate();
                        }
                    }
                    _ => *paint = Paint::Flat(ink.duplicate()),
                }
            }
        }
        "alpha" => {
            if let (Paint::Flat(ink), Some(a)) = (&mut *paint, number) {
                *ink = ink.at_alpha((a / 100.0).clamp(0.0, 1.0));
            }
        }
        _ => {
            if let Paint::Gradient(g) = paint {
                gradient_into(g, what, number, new);
            }
        }
    }
}

fn gradient_into(g: &mut Gradient, what: &str, number: Option<f64>, new: Option<&Ink>) {
    let share = number.map(|v| v / 100.0);
    match (what, number, share) {
        ("angle", Some(v), _) => g.angle = v,
        ("cx", _, Some(v)) => g.center.0 = v,
        ("cy", _, Some(v)) => g.center.1 = v,
        ("radius", _, Some(v)) => g.radius = v.max(0.01),
        ("turn", ..) => {
            for s in &mut g.stops {
                s.at = 1.0 - s.at;
            }
            g.stops.reverse();
        }
        ("stop.add", _, Some(at)) => {
            // The colour that is there already, so nothing jumps.
            let near = |up: bool| {
                g.stops
                    .iter()
                    .filter(|s| if up { s.at >= at } else { s.at <= at })
                    .min_by(|a, b| (a.at - at).abs().total_cmp(&(b.at - at).abs()))
            };
            let ink = near(false)
                .or_else(|| near(true))
                .map(|s| s.ink.duplicate());
            if let Some(ink) = new.cloned().or(ink) {
                g.add_stop(at.clamp(0.0, 1.0), ink);
            }
        }
        _ => {
            let Some((i, what)) = what.strip_prefix("stop.").and_then(|k| k.split_once('.')) else {
                return;
            };
            let Ok(i) = i.parse::<usize>() else { return };
            if i >= g.stops.len() {
                return;
            }
            match what {
                "at" => {
                    if let Some(at) = share {
                        // It goes no further than the ones beside it.
                        let low = if i > 0 { g.stops[i - 1].at } else { 0.0 };
                        let high = g.stops.get(i + 1).map_or(1.0, |s| s.at);
                        g.stops[i].at = at.clamp(low, high);
                    }
                }
                "color" => {
                    if let Some(ink) = new {
                        g.stops[i].ink = ink.duplicate();
                    }
                }
                "alpha" => {
                    if let Some(a) = share {
                        g.stops[i].ink = g.stops[i].ink.at_alpha(a.clamp(0.0, 1.0));
                    }
                }
                "remove" if g.stops.len() > 2 => {
                    g.stops.remove(i);
                }
                _ => {}
            }
        }
    }
}

/// What a step of `key` is called.
fn says(key: &str) -> &'static str {
    let first = key.split('.').next().unwrap_or(key);
    match first {
        "x" | "y" => "Move",
        "w" | "h" => "Resize",
        "turn" => "Turn",
        "fill" => "Change the fill",
        "stroke" => "Change the line",
        "ground" => "Change the ground",
        "effect" => "Change an effect",
        "text" => "Change the text",
        "corner" | "smooth" => "Round the corners",
        "opacity" => "Change how much is seen",
        "name" => "Rename",
        "knot" => "Change the points",
        "board" => "Change the board",
        "trace" => "Change the picture to trace",
        "family" => "Change every icon",
        "symmetry" => "Change the symmetry",
        "joint" => "Put together",
        "role" => "Change the part",
        _ => "Change",
    }
}

/// Changes `key` of what is chosen to `value`, as a person wrote it. Changes with the
/// same `gesture`, which is not 0, are one step. Says whether anything changed.
pub fn write(inner: &mut Inner, key: &str, value: &str, gesture: i64) -> bool {
    if inner.session.board().is_none() {
        return false;
    }
    inner.still();
    let one_step = if gesture == 0 {
        String::new()
    } else {
        format!("{key}#{gesture}")
    };
    let step = one_step.as_str();
    let number = sum(value);
    match key {
        "name" => return rename(inner, value, step),
        "grid.step" => {
            if let Some(v) = number {
                inner.looks.step = v.clamp(0.05, 10_000.0);
            }
            return true;
        }
        "grid.snap" => {
            inner.looks.snap_grid = value == "true";
            return true;
        }
        _ => {}
    }
    if key.starts_with("board.") || key.starts_with("family.") || key.starts_with("symmetry.") {
        return board_into(inner, key, value, step);
    }
    if key.starts_with("trace.") {
        return trace_into(inner, key, value, step);
    }
    if let Some(what) = key.strip_prefix("ground.") {
        let new = ink(inner, value, 1.0);
        return inner.edit(says(key), step, |board, _, _| {
            paint_into(&mut board.ground, what, value, new.as_ref());
        });
    }
    if key.starts_with("knot.") {
        return knots_into(inner, key, value, step);
    }
    if matches!(key, "x" | "y" | "w" | "h" | "turn") {
        return number.is_some_and(|v| place_into(inner, key, v, step));
    }
    if let Some((which, what)) = ["fill", "stroke"]
        .into_iter()
        .find_map(|p| Some((p, key.strip_prefix(p)?.strip_prefix('.')?)))
    {
        let of_paint = which == "fill"
            || !matches!(
                what,
                "width" | "cap" | "join" | "side" | "dash" | "gap" | "offset"
            );
        if of_paint {
            return look_into(inner, which == "fill", what, value, step);
        }
    }
    if key == "effect.add" {
        return add_effect(inner, value);
    }
    let own = key.starts_with("stroke.");
    inner.edit(says(key), step, |board, chosen, _| {
        for id in owners(board, chosen, own) {
            board.change(id, |node| match number {
                Some(v) if key != "text" => into_node(node, key, v),
                _ => word_into(node, key, value),
            });
        }
    })
}

/// Which nodes a change is for: the chosen, or with `paint` those of them that are
/// painted.
fn owners(board: &estela_core::doc::Board, chosen: &[Id], paint: bool) -> Vec<Id> {
    if !paint {
        return chosen.to_vec();
    }
    let nodes: Vec<Arc<Node>> = chosen
        .iter()
        .filter_map(|id| board.node(*id).cloned())
        .collect();
    let mut out = Vec::new();
    painted(&nodes, &mut out);
    out.iter().map(|n| n.id).collect()
}

fn look_into(inner: &mut Inner, fill: bool, what: &str, value: &str, step: &str) -> bool {
    let alpha = {
        // The colour changes and not how much of it is seen.
        let panel = inner.one().and_then(|n| {
            let paint = if fill {
                &n.fill
            } else {
                &n.stroke.as_ref()?.paint
            };
            match paint {
                Paint::Gradient(g) => {
                    let i = what.strip_prefix("stop.")?.split_once('.')?.0;
                    Some(g.stops.get(i.parse::<usize>().ok()?)?.ink.alpha())
                }
                _ => Some(paint.first()?.alpha()),
            }
        });
        panel.filter(|a| *a > 0.0).unwrap_or(1.0)
    };
    let new = ink(inner, value, alpha);
    if what.ends_with("color") && new.is_none() {
        return false;
    }
    let width = inner.line_width();
    let done = inner.edit(
        says(if fill { "fill" } else { "stroke" }),
        step,
        |board, chosen, _| {
            for id in owners(board, chosen, true) {
                board.change(id, |node| {
                    if fill {
                        paint_into(&mut node.fill, what, value, new.as_ref());
                        return;
                    }
                    let mut stroke = node.stroke.take().unwrap_or_else(|| {
                        let mut s = Stroke::new(Ink::Named("ink".into(), 255), width);
                        s.paint = Paint::None;
                        s
                    });
                    paint_into(&mut stroke.paint, what, value, new.as_ref());
                    node.stroke = stroke.paint.is_some().then_some(stroke);
                });
            }
        },
    );
    // What is drawn next looks like this.
    if let Some(node) = inner.one() {
        if node.shape().is_some() {
            inner.look.fill = node.fill.duplicate();
            inner.look.stroke.clone_from(&node.stroke);
        }
    }
    done
}

fn add_effect(inner: &mut Inner, value: &str) -> bool {
    let Some(kind) = Kind::named(value) else {
        return false;
    };
    let icon = inner.session.board().is_some_and(|b| b.icon);
    let icon_scale = if icon { 1.0 / 20.0 } else { 1.0 };
    let name = format!("Add {}", kind.spec().name.to_lowercase());
    inner.edit(&name, "", |board, chosen, e| {
        let center = board.center();
        let ids = studio::ids_copy(chosen);
        for id in ids {
            // Copies go round the middle of the board, which is where a pattern is
            // drawn from, and the rest is about the thing itself.
            let own = ops::node_bounds(board, id, e).map_or(center, |r| r.center());
            let about = if matches!(kind, Kind::Around | Kind::Mirror) {
                center
            } else {
                own
            };
            let way = ops::way_to(board, id, e).inverse();
            let mut effect = Effect::new(kind, way * about);
            if icon {
                effect.grow(icon_scale);
                effect.place(|_| way * about);
            }
            board.change(id, |n| n.effects.push(effect));
        }
    })
}

fn rename(inner: &mut Inner, value: &str, step: &str) -> bool {
    let name = value.trim();
    if name.is_empty() {
        return false;
    }
    inner.edit(says("name"), step, |board, chosen, _| {
        if chosen.is_empty() {
            board.name = name.to_string();
        }
        for id in chosen.iter() {
            board.change(*id, |n| n.name = name.to_string());
        }
    })
}

fn trace_into(inner: &mut Inner, key: &str, value: &str, step: &str) -> bool {
    let number = sum(value);
    let truth = value == "true";
    let name = says(key);
    inner.edit(name, step, |board, _, _| {
        if key == "trace.remove" {
            board.trace = None;
            return;
        }
        let Some(trace) = &mut board.trace else {
            return;
        };
        // A picture keeps its shape: one side follows the other.
        let resize = |trace: &mut Trace, scale: f64| {
            trace.width *= scale;
            trace.height *= scale;
        };
        match (key, number) {
            ("trace.x", Some(v)) => trace.x = v,
            ("trace.y", Some(v)) => trace.y = v,
            ("trace.width", Some(v)) => resize(trace, v.max(1.0) / trace.width.max(1e-6)),
            ("trace.height", Some(v)) => resize(trace, v.max(1.0) / trace.height.max(1e-6)),
            ("trace.opacity", Some(v)) => trace.opacity = (v / 100.0).clamp(0.0, 1.0),
            ("trace.hidden", _) => trace.hidden = truth,
            ("trace.locked", _) => trace.locked = truth,
            _ => {}
        }
    })
}

fn board_into(inner: &mut Inner, key: &str, value: &str, step: &str) -> bool {
    let number = sum(value);
    let truth = value == "true";
    let name = says(key);
    if let Some(what) = key.strip_prefix("family.") {
        let Some(v) = number.map(|v| v.clamp(0.0, 100.0)) else {
            return false;
        };
        return inner.session.edit(name, step, |d, _, _| {
            let was = d.family.stroke;
            match what {
                "stroke" => d.family.stroke = v.max(0.05),
                "melt" => d.family.melt = v,
                "moat" => d.family.moat = v,
                _ => {}
            }
            let now = d.family.stroke;
            if (now - was).abs() > 1e-9 {
                // The lines that had the family's width have the new one.
                for board in d.boards.iter_mut().filter(|b| b.icon) {
                    let board = Arc::make_mut(board);
                    let mut ids = Vec::new();
                    board.walk(|n| {
                        let own = n
                            .stroke
                            .as_ref()
                            .is_some_and(|s| (s.width - was).abs() < 1e-6);
                        if own {
                            ids.push(n.id);
                        }
                    });
                    for id in ids {
                        board.change(id, |n| {
                            if let Some(s) = &mut n.stroke {
                                s.width = now;
                            }
                        });
                    }
                }
            }
        });
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "held to a few hundred"
    )]
    let done = inner.edit(name, step, |board, _, _| match (key, number) {
        ("board.w", Some(v)) => board.width = v.clamp(1.0, 100_000.0),
        ("board.h", Some(v)) => board.height = v.clamp(1.0, 100_000.0),
        ("board.group", _) => board.group = value.trim().to_string(),
        ("board.icon", _) => board.icon = truth,
        ("symmetry.around", Some(v)) => {
            board.symmetry.around = v.round().clamp(1.0, 120.0) as u32;
        }
        ("symmetry.mirror", _) => board.symmetry.mirror = truth,
        _ => {}
    });
    if key == "board.icon" || (key.starts_with("board.") && inner.camera.fitted) {
        inner.front();
    }
    done
}

fn knots_into(inner: &mut Inner, key: &str, value: &str, step: &str) -> bool {
    use estela_core::bend;
    let number = sum(value);
    let Some((subs, way)) = crate::sheet::tools::bent(inner) else {
        return false;
    };
    let Some(first) = inner
        .session
        .view
        .knots
        .first()
        .and_then(|(s, k)| subs.get(*s)?.knots.get(*k))
        .copied()
    else {
        return false;
    };
    let at = way * first.at;
    match (key, number) {
        ("knot.x" | "knot.y", Some(v)) => {
            let to = if key == "knot.x" {
                kurbo::Point::new(v, at.y)
            } else {
                kurbo::Point::new(at.x, v)
            };
            let by = way.inverse() * to - first.at;
            inner.edit_knots_as(says(key), step, |subs, knots| bend::shift(subs, knots, by));
        }
        ("knot.round", Some(v)) => {
            inner.edit_knots_as(says(key), step, |subs, knots| {
                bend::round(subs, knots, v.max(0.0));
            });
        }
        ("knot.tie", _) => inner.tie_knots(match value {
            "smooth" => Tie::Smooth,
            "even" => Tie::Even,
            _ => Tie::Corner,
        }),
        _ => return false,
    }
    true
}

fn place_into(inner: &mut Inner, key: &str, value: f64, step: &str) -> bool {
    let Some(bounds) = inner.session.chosen_bounds() else {
        return false;
    };
    let name = says(key);
    match key {
        "x" | "y" => {
            let by = if key == "x" {
                Vec2::new(value - bounds.x0, 0.0)
            } else {
                Vec2::new(0.0, value - bounds.y0)
            };
            inner.edit(name, step, |board, chosen, e| {
                ops::shift(board, chosen, by, e);
            })
        }
        "turn" => {
            let center = bounds.center();
            inner.edit(name, step, |board, chosen, e| {
                if let [id] = chosen[..] {
                    // Its own number is what is written, and it turns about its pivot.
                    if let Some(node) = board.node(id).cloned() {
                        let pivot = ops::way_to(board, id, e) * ops::pivot(&node, e);
                        let by = (value - node.turn).to_radians();
                        ops::map(board, &[id], Affine::rotate_about(by, pivot), false, e);
                        board.change(id, |n| n.turn = value);
                    }
                } else {
                    let by = Affine::rotate_about(value.to_radians(), center);
                    ops::map(board, chosen, by, false, e);
                }
            })
        }
        _ => {
            let Some((frame, way)) = inner.session.frame() else {
                return false;
            };
            let [xx, yx, xy, yy, ..] = way.as_coeffs();
            let (long, own) = if key == "w" {
                (frame.width() * xx.hypot(yx), xx.hypot(yx))
            } else {
                (frame.height() * xy.hypot(yy), xy.hypot(yy))
            };
            if long < 1e-9 || own < 1e-9 || value.abs() < 1e-3 {
                return false;
            }
            let k = value / long;
            // What has one size keeps its form.
            let even = matches!(
                inner.one().as_ref().and_then(|n| n.shape()),
                Some(
                    Shape::Text(_) | Shape::Ngon { .. } | Shape::Lobes { .. } | Shape::Tear { .. }
                )
            );
            let (kx, ky) = match (even, key) {
                (true, _) => (k, k),
                (_, "w") => (k, 1.0),
                _ => (1.0, k),
            };
            let held = Rect::origin(&frame).to_vec2();
            let grow = Affine::translate(held)
                * Affine::scale_non_uniform(kx, ky)
                * Affine::translate(-held);
            let by = way * grow * way.inverse();
            inner.edit(name, step, |board, chosen, e| {
                ops::map(board, chosen, by, false, e);
            })
        }
    }
}

/// What `key` is now, for a drag that starts from it.
pub fn value(inner: &mut Inner, key: &str) -> Option<f64> {
    let panel = read(inner);
    let rows = panel.groups.iter().flat_map(|g| &g.rows);
    let mut cells = rows.flat_map(|r| &r.cells);
    sum(&cells.find(|c| c.key == key)?.shown)
}

/// Whether what is on the sheet is the drawing itself and not one of its poses.
#[must_use]
pub fn at_rest(inner: &Inner) -> bool {
    inner.session.view.pose == REST
}

#[cfg(test)]
mod tests {
    use super::sum;

    #[test]
    fn a_number_may_be_a_sum() {
        for (text, value) in [
            ("24", 24.0),
            (" 24 * 2 + 1 ", 49.0),
            ("-3.5", -3.5),
            ("(1 + 2) * 4", 12.0),
            ("10/4", 2.5),
            ("1,5", 1.5),
            ("50%", 50.0),
            ("12px", 12.0),
            ("8 - -2", 10.0),
        ] {
            assert_eq!(sum(text), Some(value), "{text}");
        }
        for text in ["", "a", "1 +", "2 apples", "1/0", "((1)"] {
            assert_eq!(sum(text), None, "{text}");
        }
        assert_eq!(sum(&"(".repeat(1000)), None);
    }
}
