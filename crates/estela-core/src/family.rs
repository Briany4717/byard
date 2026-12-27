//! A family of icons as RFC-0091 keeps it, in and out.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use kurbo::{Affine, BezPath, Point, Rect, Vec2};
use toml::{Table, Value};

use crate::doc::{Board, Body, Document, Family, Id, Node, Role};
use crate::eval::{Evaluator, Piece};
use crate::format::{Reader, as_number, count, read_family};
use crate::geom::Winding;
use crate::icon::Icon;
use crate::paint::{Ink, Paint, Stroke};
use crate::shape::{Knot, Shape, Sub};
use crate::write::{number, path_text, quoted};

type Read<T> = Result<T, String>;

/// Whether `text` is a family's file: it has a `[set]` or an `[icon.…]`.
#[must_use]
pub fn is_family(text: &str) -> bool {
    text.lines().map(str::trim_start).any(|line| {
        line.starts_with("[set]") || line.starts_with("[icon.") || line.starts_with("[icon]")
    })
}

/// Reads a family into a document with a board for each icon. Says too what in it is
/// not known.
///
/// # Errors
/// When it is not TOML, or something in it is not what its key takes.
pub fn read(text: &str, name: &str) -> Read<(Document, Vec<String>)> {
    let table: Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let mut notes = Vec::new();
    let mut document = Document {
        name: name.to_string(),
        ..Document::default()
    };
    let mut top = Reader::new(table, "the file", &mut notes);
    let set = top.table("set")?;
    let icons = top.table("icon")?.unwrap_or_default();
    top.done();
    if let Some(set) = set {
        document.family = read_family(set, "set", &mut notes)?;
    }
    let mut same: Vec<(String, String, usize)> = Vec::new();
    for (name, value) in icons {
        let place = format!("icon \"{name}\"");
        let Value::Table(table) = value else {
            return Err(format!("{place} has to be a table"));
        };
        let mut reader = Reader::new(table, &place, &mut notes);
        if let Some(other) = reader.text("same_as")? {
            same.push((name, other, document.boards.len()));
            reader.done();
            continue;
        }
        let grid = document.family.grid;
        let mut board = Board::new(document.fresh(), name, grid, grid);
        board.icon = true;
        board.group = reader.text("group")?.unwrap_or_default();
        let joined = reader.flag("joined")?;
        let lines = reader.array("lines")?;
        let drop = reader.array("drop")?;
        reader.done();
        for (value, is_drop) in lines
            .into_iter()
            .map(|v| (v, false))
            .chain(drop.into_iter().map(|v| (v, true)))
        {
            let role = match (is_drop, joined) {
                (false, _) => Role::Line,
                (true, false) => Role::Drop,
                (true, true) => Role::Joined,
            };
            let id = document.fresh();
            let node = read_node(value, id, role, &document.family, &place, &mut notes)?;
            board.nodes.push(Arc::new(node));
        }
        document.boards.push(Arc::new(board));
    }
    // One that is the same as another is a copy here, with the name of the other in
    // its group's place kept by its drawing.
    for (added, (name, other, at)) in same.into_iter().enumerate() {
        let Some(board) = document.boards.iter().find(|b| b.name == other).cloned() else {
            return Err(format!("icon \"{name}\": there is no \"{other}\""));
        };
        let mut copy = Board::clone(&board);
        copy.id = document.fresh();
        copy.name = name;
        let mut was = std::collections::BTreeMap::new();
        for node in &mut copy.nodes {
            document.renumber(node, &mut was);
        }
        document.boards.insert(at + added, Arc::new(copy));
    }
    Ok((document, notes))
}

fn points(reader: &mut Reader<'_>, key: &str) -> Read<Option<Vec<Point>>> {
    if !reader.has(key) {
        return Ok(None);
    }
    let all = reader.array(key)?;
    let all: Option<Vec<Point>> = all
        .iter()
        .map(|p| match p.as_array().map(Vec::as_slice) {
            Some([x, y]) => Some(Point::new(as_number(x)?, as_number(y)?)),
            _ => None,
        })
        .collect();
    match all.filter(|a| a.len() > 1) {
        Some(all) => Ok(Some(all)),
        None => reader.wrong(key, "a list of points"),
    }
}

fn corners(reader: &mut Reader<'_>, wants: usize) -> Read<Vec<f64>> {
    let all = match reader.take("radius") {
        None => vec![0.0],
        Some(value) => match (as_number(&value), value.as_array()) {
            (Some(r), _) => vec![r],
            (None, Some(all)) => all.iter().filter_map(as_number).collect(),
            _ => Vec::new(),
        },
    };
    let all = if all.len() == 1 {
        vec![all[0]; wants]
    } else {
        all
    };
    if all.len() < wants {
        return reader.wrong("radius", "a number, or one for each corner");
    }
    Ok(all)
}

/// The name, the shape and the turn of one shape of an icon.
fn read_shape(reader: &mut Reader<'_>) -> Read<(&'static str, Shape, f64)> {
    let through = |points: Vec<Point>, rounds: &[f64], closed: bool| Shape::Path {
        subs: vec![Sub {
            knots: points
                .into_iter()
                .zip(rounds)
                .map(|(p, r)| Knot {
                    round: r.max(0.0),
                    ..Knot::corner(p)
                })
                .collect(),
            closed,
        }],
        winding: Winding::NonZero,
    };
    if let Some(d) = reader.text("path")? {
        let Ok(path) = BezPath::from_svg(&d) else {
            return reader.wrong("path", "the text of an SVG path");
        };
        let shape = Shape::Path {
            subs: Sub::all_of(&path),
            winding: Winding::NonZero,
        };
        return Ok(("Path", shape, 0.0));
    }
    if let Some(points) = points(reader, "line")? {
        // Its ends have a place in the list of radii only when all are given.
        let rounds = corners(reader, 1)?;
        let inner = points.len() - 2;
        let rounds: Vec<f64> = if rounds.len() == inner && inner > 1 {
            [0.0].into_iter().chain(rounds).chain([0.0]).collect()
        } else {
            let r = rounds[0];
            (0..points.len())
                .map(|i| rounds.get(i).copied().unwrap_or(r))
                .collect()
        };
        return Ok(("Line", through(points, &rounds, false), 0.0));
    }
    if let Some(points) = points(reader, "polygon")? {
        let rounds = corners(reader, points.len())?;
        return Ok(("Polygon", through(points, &rounds, true), 0.0));
    }
    if let Some([x, y, w, h]) = reader.numbers("rect")? {
        let r = corners(reader, 4)?;
        let shape = Shape::Rect {
            rect: Rect::new(x, y, x + w, y + h),
            radii: [r[0], r[1], r[2], r[3]],
            smooth: 1.0,
        };
        return Ok(("Rect", shape, 0.0));
    }
    if let Some([x, y, r]) = reader.numbers("circle")? {
        let shape = Shape::Ellipse {
            center: Point::new(x, y),
            radii: Vec2::new(r, r),
            start: 0.0,
            sweep: 360.0,
            hole: 0.0,
        };
        return Ok(("Circle", shape, 0.0));
    }
    if let Some([x, y, radius]) = reader.numbers("lobes")? {
        let shape = Shape::Lobes {
            center: Point::new(x, y),
            radius,
            n: count(reader.number_or("n", 5.0)?, 200),
            depth: reader.number_or("depth", 0.1)?.clamp(0.0, 1.0),
        };
        return Ok(("Lobes", shape, reader.number_or("turn", 0.0)?));
    }
    if let Some([x, y, outer, inner]) = reader.numbers("star")? {
        let n = count(reader.number_or("n", 5.0)?, 100);
        let radius = reader.number_or("radius", 0.0)?;
        let at = |i: u32| {
            let a = f64::from(i) / f64::from(2 * n) * std::f64::consts::TAU
                - std::f64::consts::FRAC_PI_2;
            let r = if i % 2 == 0 { outer } else { inner };
            Point::new(x + r * a.cos(), y + r * a.sin())
        };
        let points: Vec<Point> = (0..2 * n).map(at).collect();
        let rounds = vec![radius; points.len()];
        return Ok(("Star", through(points, &rounds, true), 0.0));
    }
    if let Some([x, y, radius]) = reader.numbers("tear")? {
        let shape = Shape::Tear {
            center: Point::new(x, y),
            radius,
            tip: 0.12,
        };
        // The family counts from a tip to the right, and Estela from one up and to
        // the right, which is where a box's second corner is.
        return Ok(("Tear", shape, reader.number_or("turn", 0.0)? + TEAR_TURN));
    }
    reader.wrong(
        "lines",
        "shapes: `path`, `line`, `polygon`, `rect`, `circle`, `lobes`, `star`, `tear` or `inside`",
    )
}

/// What is between a tear's turn in a family and in Estela, in degrees.
const TEAR_TURN: f64 = 45.0;

fn read_node(
    value: Value,
    id: Id,
    role: Role,
    family: &Family,
    place: &str,
    notes: &mut Vec<String>,
) -> Read<Node> {
    let Value::Table(table) = value else {
        return Err(format!("{place}: a shape has to be a table"));
    };
    let mut reader = Reader::new(table, place, notes);
    if let Some(inner) = reader.table("inside")? {
        reader.done();
        let inside_place = format!("{place}, inside");
        let mut reader = Reader::new(inner, &inside_place, notes);
        let (_, shape, turn) = read_shape(&mut reader)?;
        reader.done();
        return Ok(Node {
            role: Role::Inside,
            turn,
            fill: Paint::Flat(Ink::Named("azure".into(), 255)),
            ..Node::new(id, "Inside", Body::Shape(shape))
        });
    }
    let (name, shape, turn) = read_shape(&mut reader)?;
    let own = reader.number("stroke")?;
    let fill = reader.flag("fill")?;
    reader.done();
    let ink = Ink::Named(if role == Role::Line { "ink" } else { "azure" }.into(), 255);
    let mut node = Node::new(id, name, Body::Shape(shape));
    (node.role, node.turn) = (role, turn);
    if own.is_none() && (fill || role != Role::Line) {
        node.fill = Paint::Flat(ink);
    } else {
        node.stroke = Some(Stroke::new(ink, own.unwrap_or(family.stroke).max(0.01)));
    }
    Ok(node)
}

/// The icons of `document` as a family's file. Says too what did not fit in one, by
/// icon.
///
/// A shape that is only a shape goes as it is. One with an effect, or a group, goes
/// as the path it makes.
#[must_use]
pub fn write(document: &Document, evaluator: &mut Evaluator) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut notes = Vec::new();
    let f = &document.family;
    let n = |v: f64| number(v, 3);
    // Writing to a string does not fail, here and below.
    let _ = write!(
        out,
        "[set]\ngrid = {}\nstroke = {}\nmelt = {}\nmoat = {}\n",
        n(f.grid),
        n(f.stroke),
        n(f.melt),
        n(f.moat)
    );
    let mut written: HashMap<&str, usize> = HashMap::new();
    for board in document.boards.iter().filter(|b| b.icon) {
        let name = &board.name;
        if written.insert(name, 1).is_some() {
            notes.push(format!(
                "{name}: two icons have this name, and the first is kept"
            ));
            continue;
        }
        let key = if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !name.is_empty()
        {
            Cow::Borrowed(name.as_str())
        } else {
            Cow::Owned(quoted(name))
        };
        let _ = write!(out, "\n[icon.{key}]\n");
        if !board.group.is_empty() {
            let _ = writeln!(out, "group = {}", quoted(&board.group));
        }
        let joined = |n: &Arc<Node>| matches!(n.role, Role::Joined | Role::Inside);
        if board.nodes.iter().any(joined) && board.nodes.iter().any(|n| n.role == Role::Drop) {
            notes.push(format!(
                "{name}: some of its drop is joined and some is not, and a family has one or the other"
            ));
        }
        for (key, drop) in [("lines", false), ("drop", true)] {
            let nodes = board.nodes.iter().filter(|n| !n.hidden);
            let shapes: Vec<String> = nodes
                .filter(|n| (n.role != Role::Line) == drop)
                .flat_map(|node| write_node(node, f, evaluator, Evaluator::tolerance(board)))
                .collect();
            if !shapes.is_empty() {
                let _ = writeln!(out, "{key} = [");
                for shape in shapes {
                    let _ = writeln!(out, "  {{ {shape} }},");
                }
                let _ = writeln!(out, "]");
            }
        }
        if board.nodes.iter().any(joined) {
            let _ = writeln!(out, "joined = true");
        }
    }
    (out, notes)
}

fn write_node(
    node: &Arc<Node>,
    family: &Family,
    evaluator: &mut Evaluator,
    tolerance: f64,
) -> Vec<String> {
    let n = |v: f64| number(v, 3);
    let drop = node.role != Role::Line;
    let plain = node.effects.iter().all(|e| !e.on) && (node.scale - 1.0).abs() < 1e-9;
    let as_is = node
        .shape()
        .filter(|_| plain)
        .and_then(|s| own_words(node, s));
    let pieces;
    let shapes: Vec<(Cow<'_, str>, &Piece)> = {
        pieces = evaluator.node(node, tolerance);
        pieces
            .iter()
            .map(|p| {
                let d = match &as_is {
                    Some(text) => Cow::Borrowed(text.as_str()),
                    None => Cow::Owned(format!("path = {}", quoted(&path_text(&p.path, 3)))),
                };
                (d, p)
            })
            .collect()
    };
    let mut out = Vec::new();
    for (shape, piece) in shapes {
        if node.role == Role::Inside {
            out.push(format!("inside = {{ {shape} }}"));
            continue;
        }
        let stroke = piece.stroke.as_ref().filter(|s| s.paint.is_some());
        let fill_out = piece.fill.is_some() || stroke.is_none();
        if let Some(stroke) = stroke {
            if fill_out {
                out.push(if drop {
                    format!("{shape}")
                } else {
                    format!("{shape}, fill = true")
                });
            }
            let usual = !drop && (stroke.width - family.stroke).abs() < 1e-3;
            out.push(if usual {
                shape.into_owned()
            } else {
                format!("{shape}, stroke = {}", n(stroke.width))
            });
        } else if fill_out {
            out.push(if drop {
                shape.into_owned()
            } else {
                format!("{shape}, fill = true")
            });
        }
    }
    out
}

/// `shape` by the word the file has for it, when it has one.
fn own_words(node: &Node, shape: &Shape) -> Option<String> {
    let n = |v: f64| number(v, 3);
    let turned = node.turn.rem_euclid(360.0) > 1e-6;
    match shape {
        Shape::Rect {
            rect,
            radii,
            smooth,
        } if !turned && (*smooth > 0.99 || radii.iter().all(|r| *r < 1e-9)) => {
            let radius = if radii.iter().all(|r| (r - radii[0]).abs() < 1e-9) {
                n(radii[0])
            } else {
                format!("[{}]", radii.map(n).join(", "))
            };
            Some(format!(
                "rect = [{}, {}, {}, {}], radius = {radius}",
                n(rect.x0),
                n(rect.y0),
                n(rect.width()),
                n(rect.height())
            ))
        }
        Shape::Ellipse {
            center,
            radii,
            sweep,
            hole,
            ..
        } if (radii.x - radii.y).abs() < 1e-9 && sweep.abs() > 359.999 && *hole < 1e-9 => {
            let (x, y) = (n(center.x), n(center.y));
            Some(format!("circle = [{x}, {y}, {}]", n(radii.x)))
        }
        Shape::Lobes {
            center,
            radius,
            n: count,
            depth,
        } => {
            let turn = if turned {
                format!(", turn = {}", n(node.turn))
            } else {
                String::new()
            };
            Some(format!(
                "lobes = [{}, {}, {}], n = {count}, depth = {}{turn}",
                n(center.x),
                n(center.y),
                n(*radius),
                n(*depth)
            ))
        }
        Shape::Tear {
            center,
            radius,
            tip,
        } if (tip - 0.12).abs() < 1e-6 => Some(format!(
            "tear = [{}, {}, {}], turn = {}",
            n(center.x),
            n(center.y),
            n(*radius),
            n((node.turn - TEAR_TURN).rem_euclid(360.0))
        )),
        Shape::Path { subs, .. } if !turned && subs.len() == 1 => {
            let sub = &subs[0];
            let sharp = |k: &Knot| k.before.hypot2() < 1e-12 && k.after.hypot2() < 1e-12;
            if !sub.knots.iter().all(sharp) || !sub.knots.iter().any(|k| k.round > 0.0) {
                return None;
            }
            let points: Vec<String> = sub
                .knots
                .iter()
                .map(|k| format!("[{}, {}]", n(k.at.x), n(k.at.y)))
                .collect();
            let inner = if sub.closed {
                &sub.knots[..]
            } else {
                &sub.knots[1..sub.knots.len() - 1]
            };
            let first = inner.first()?.round;
            let radius = if inner.iter().all(|k| (k.round - first).abs() < 1e-9) {
                n(first)
            } else {
                let all: Vec<String> = inner.iter().map(|k| n(k.round)).collect();
                format!("[{}]", all.join(", "))
            };
            let word = if sub.closed { "polygon" } else { "line" };
            Some(format!(
                "{word} = [{}], radius = {radius}",
                points.join(", ")
            ))
        }
        _ => None,
    }
}

/// Makes a board an icon of `family`: what it has is brought to the size of the grid,
/// and its lines to the family's width.
pub fn to_grid(board: &mut Board, family: &Family, evaluator: &mut Evaluator) {
    let size = board.width.max(board.height);
    let by = family.grid / size.max(1e-9);
    let shift = Vec2::new(size - board.width, size - board.height) / 2.0;
    if (by - 1.0).abs() > 1e-9 || shift.hypot() > 1e-9 {
        let to = Affine::scale(by) * Affine::translate(shift);
        for node in &mut board.nodes {
            *node = Arc::new(crate::ops::mapped(node, to, true, evaluator));
        }
    }
    (board.width, board.height) = (family.grid, family.grid);
    board.icon = true;
}

/// Whether two boards would be drawn as the same icon.
#[must_use]
pub fn same_drawing(a: &Board, b: &Board) -> bool {
    fn same(a: &Node, b: &Node) -> bool {
        let bodies = match (&a.body, &b.body) {
            (Body::Shape(a), Body::Shape(b)) => a == b,
            (Body::Group { nodes: a, joint: j }, Body::Group { nodes: b, joint: k }) => {
                j == k && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
            }
            _ => false,
        };
        let line = |n: &Node| n.stroke.as_ref().map(|s| s.width.to_bits());
        bodies
            && a.role == b.role
            && line(a) == line(b)
            && a.fill.is_some() == b.fill.is_some()
            && a.effects == b.effects
            && a.turn.to_bits() == b.turn.to_bits()
    }
    a.nodes.len() == b.nodes.len() && a.nodes.iter().zip(&b.nodes).all(|(a, b)| same(a, b))
}

/// The icon on `board`, for a list that draws many.
#[must_use]
pub fn drawn(document: &Document, board: &Board, evaluator: &mut Evaluator) -> Icon {
    Icon::of(evaluator, board, &document.family)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = r#"
[set]
grid = 24
stroke = 1.75
melt = 0.7
moat = 1.45

[icon.jar]
group = "Byard"
lines = [
  { path = "M7.75 3.4H16.25" },
  { rect = [5, 6.6, 14, 14.2], radius = 5.4 },
]
drop = [
  { tear = [12, 14.3, 2.7], turn = 270 },
]

[icon.jam]
same_as = "jar"

[icon.refresh]
group = "Arrows"
lines = [
  { path = "M19.5 14A7.75 7.75 0 1 1 17 6.05" },
  { line = [[7, 10.5], [12, 15.5], [17, 10.5]], radius = 1 },
  { circle = [10, 10, 2], fill = true },
]
drop = [
  { polygon = [[20.4, 2.6], [20.4, 9.4], [13.6, 9.4]], radius = 1.1 },
  { path = "M17.6 17.6L19.6 19.6", stroke = 3.1 },
]
joined = true
"#;

    #[test]
    fn a_family_comes_in_and_goes_out_the_same() {
        assert!(is_family(FAMILY));
        let (document, notes) = read(FAMILY, "byard").unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let names: Vec<&str> = document.boards.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["jar", "jam", "refresh"]);
        assert!(same_drawing(&document.boards[0], &document.boards[1]));
        let mut evaluator = Evaluator::new(Arc::default());
        let (text, notes) = write(&document, &mut evaluator);
        assert!(notes.is_empty(), "{notes:?}");
        let (again, _) = read(&text, "byard").unwrap();
        for (a, b) in document.boards.iter().zip(&again.boards) {
            for weight in [200.0, 700.0] {
                let area = |b| {
                    let icon = drawn(&document, b, &mut Evaluator::new(Arc::default()));
                    icon.at(weight).whole().area()
                };
                let (x, y) = (area(a), area(b));
                assert!((x - y).abs() < 0.01, "{}: {x} {y}\n{text}", a.name);
            }
        }
    }

    #[test]
    fn a_tear_points_where_the_family_says() {
        let (document, _) = read(FAMILY, "byard").unwrap();
        let mut evaluator = Evaluator::new(Arc::default());
        let tear = evaluator.node(&document.boards[0].nodes[2], 0.001);
        let bounds = tear[0].bounds().unwrap();
        // Up, at 270 degrees.
        assert!(
            bounds.y0 < 14.3 - 3.2 && (bounds.y1 - 17.0).abs() < 0.05,
            "{bounds:?}"
        );
    }
}
