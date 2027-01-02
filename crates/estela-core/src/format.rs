//! A document as text: TOML with a line for each node, in one order and with short
//! numbers, so a change to a drawing is a small diff.
//!
//! The words for shapes are the ones a family of icons uses (RFC-0091 §1). What has
//! its usual value is not written.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

use kurbo::{BezPath, Point, Rect, Vec2};
use toml::{Table, Value};

use crate::doc::{Board, Body, Document, Family, Id, Joint, Node, Role, Swatch, Symmetry, Trace};
use crate::effect::{Effect, Kind};
use crate::geom::{Cap, Join, Winding};
use crate::motion::{Ease, Motion, Pose, REST, Step};
use crate::paint::{Gradient, Ink, Paint, Rgba, Side, Stop, Stroke, Sweep};
use crate::shape::{Align, Face, Knot, Shape, Sub, Text, Tie};
use crate::write::{bare, number, path_text, quoted};

/// The version of the format this writes.
pub const VERSION: i64 = 1;

/// How many decimals a place on a board has.
const PLACES: usize = 3;

fn n(v: f64) -> String {
    number(v, PLACES)
}

fn list(values: &[f64]) -> String {
    let all: Vec<String> = values.iter().map(|v| n(*v)).collect();
    format!("[{}]", all.join(", "))
}

fn usual(v: f64, was: f64) -> bool {
    (v - was).abs() < 5e-4
}

/// `document` as the text of a file.
#[must_use]
pub fn write(document: &Document) -> String {
    write_with(document, |path| Cow::Borrowed(path))
}

/// As [`write()`], with the path of each picture that is traced as `place` says it.
#[must_use]
pub fn write_with(document: &Document, place: impl Fn(&str) -> Cow<'_, str>) -> String {
    let mut out = String::new();
    let f = &document.family;
    // Writing to a string does not fail, here and below.
    let _ = write!(
        out,
        "estela = {VERSION}\nname = {}\n\n[family]\ngrid = {}\nstroke = {}\nmelt = {}\nmoat = {}\n\n[palette]\n",
        quoted(&document.name),
        n(f.grid),
        n(f.stroke),
        n(f.melt),
        n(f.moat)
    );
    for swatch in &document.palette {
        let _ = writeln!(
            out,
            "{} = [\"{}\", \"{}\"]",
            quoted(&swatch.name),
            swatch.light,
            swatch.dark
        );
    }
    for board in &document.boards {
        write_board(&mut out, board, &place);
    }
    out
}

fn write_board(out: &mut String, board: &Board, place: &impl Fn(&str) -> Cow<'_, str>) {
    let _ = writeln!(out, "\n[[board]]\nname = {}", quoted(&board.name));
    if !board.group.is_empty() {
        let _ = writeln!(out, "group = {}", quoted(&board.group));
    }
    if board.icon {
        let _ = writeln!(out, "icon = true");
    }
    let _ = writeln!(out, "size = {}", list(&[board.width, board.height]));
    if board.ground.is_some() {
        let _ = writeln!(out, "ground = {}", paint(&board.ground));
    }
    if board.symmetry.is_on() {
        let _ = writeln!(
            out,
            "symmetry = {{ around = {}, mirror = {} }}",
            board.symmetry.around, board.symmetry.mirror
        );
    }
    if let Some(trace) = &board.trace {
        let mut parts = vec![
            format!("path = {}", quoted(&place(&trace.path))),
            format!("at = {}", list(&[trace.x, trace.y])),
            format!("size = {}", list(&[trace.width, trace.height])),
        ];
        if !usual(trace.opacity, 0.5) {
            parts.push(format!("opacity = {}", n(trace.opacity)));
        }
        if trace.hidden {
            parts.push("hidden = true".into());
        }
        if trace.locked {
            parts.push("locked = true".into());
        }
        let _ = writeln!(out, "trace = {{ {} }}", parts.join(", "));
    }
    // A node has an id in the file only when a pose speaks of it, counted as they are
    // on the board, so a drawing that was read is written the same.
    let poses = &board.motion.poses;
    let mut posed: BTreeMap<Id, usize> = BTreeMap::new();
    let mut order = Vec::new();
    board.walk(|node| {
        if poses.iter().any(|p| p.nodes.contains_key(&node.id)) {
            order.push(node.id);
            posed.insert(node.id, order.len());
        }
    });
    if board.nodes.is_empty() {
        let _ = writeln!(out, "nodes = []");
    } else {
        let _ = writeln!(out, "nodes = [");
        for node in &board.nodes {
            write_node(out, node, &posed, 1);
        }
        let _ = writeln!(out, "]");
    }
    for pose in &board.motion.poses {
        let _ = writeln!(
            out,
            "\n[[board.pose]]\nname = {}\nnodes = [",
            quoted(&pose.name)
        );
        // One that is gone from the board has no pose either.
        for (id, node) in order.iter().filter_map(|id| pose.nodes.get_key_value(id)) {
            let mut kept = Node::clone(node);
            kept.id = *id;
            write_node(out, &kept, &posed, 1);
        }
        let _ = writeln!(out, "]");
    }
    if board.motion.steps.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\n[board.motion]\nloop = {}\nsteps = [",
        board.motion.loops
    );
    for step in &board.motion.steps {
        let name = board.motion.pose(step.pose).map(|p| quoted(&p.name));
        let _ = write!(out, "  {{ to = {}", name.as_deref().unwrap_or("\"rest\""));
        let _ = match step.ease {
            Ease::Spring { stiffness, damping } => {
                write!(out, ", spring = {}", list(&[stiffness, damping]))
            }
            other => write!(
                out,
                ", ease = \"{}\", time = {}",
                other.name(),
                n(step.time)
            ),
        };
        let _ = writeln!(out, ", hold = {} }},", n(step.hold));
    }
    let _ = writeln!(out, "]");
}

fn write_node(out: &mut String, node: &Node, posed: &BTreeMap<Id, usize>, deep: usize) {
    let pad = "  ".repeat(deep);
    let mut parts: Vec<String> = Vec::new();
    if let Some(id) = posed.get(&node.id) {
        parts.push(format!("id = {id}"));
    }
    parts.push(format!("name = {}", quoted(&node.name)));
    match &node.body {
        Body::Shape(shape) => write_shape(&mut parts, shape),
        Body::Group { joint, .. } => {
            parts.push(format!("join = \"{}\"", joint.name()));
            match joint {
                Joint::Melt(by) => parts.push(format!("by = {}", n(*by))),
                Joint::Blend(steps) => parts.push(format!("by = {steps}")),
                _ => {}
            }
        }
    }
    if node.fill.is_some() {
        parts.push(format!("fill = {}", paint(&node.fill)));
    }
    if let Some(s) = &node.stroke {
        parts.push(format!("stroke = {}", stroke(s)));
    }
    let mut put = |key: &str, value: f64, was: f64| {
        if !usual(value, was) {
            parts.push(format!("{key} = {}", n(value)));
        }
    };
    put("turn", node.turn, 0.0);
    put("scale", node.scale, 1.0);
    put("opacity", node.opacity, 1.0);
    put("glow", node.glow, 0.0);
    put("delay", node.delay, 0.0);
    if let Some(p) = node.pivot {
        parts.push(format!("pivot = {}", list(&[p.x, p.y])));
    }
    if node.role != Role::Line {
        parts.push(format!("role = \"{}\"", node.role.name()));
    }
    if node.hidden {
        parts.push("hidden = true".into());
    }
    if node.locked {
        parts.push("locked = true".into());
    }
    if !node.effects.is_empty() {
        let all: Vec<String> = node.effects.iter().map(effect).collect();
        parts.push(format!("effects = [{}]", all.join(", ")));
    }
    let _ = write!(out, "{pad}{{ {}", parts.join(", "));
    if let Body::Group { nodes, .. } = &node.body {
        if !nodes.is_empty() {
            let _ = writeln!(out, ", nodes = [");
            for child in nodes {
                write_node(out, child, posed, deep + 1);
            }
            let _ = write!(out, "{pad}]");
        }
    }
    let _ = writeln!(out, " }},");
}

fn write_shape(parts: &mut Vec<String>, shape: &Shape) {
    let mut put = |key: &str, value: String| parts.push(format!("{key} = {value}"));
    match shape {
        Shape::Rect {
            rect,
            radii,
            smooth,
        } => {
            put(
                "rect",
                list(&[rect.x0, rect.y0, rect.width(), rect.height()]),
            );
            if radii.iter().all(|r| usual(*r, radii[0])) {
                if !usual(radii[0], 0.0) {
                    put("radius", n(radii[0]));
                }
            } else {
                put("radius", list(radii));
            }
            if !usual(*smooth, 0.0) {
                put("smooth", n(*smooth));
            }
        }
        Shape::Ellipse {
            center,
            radii,
            start,
            sweep,
            hole,
        } => {
            put("ellipse", list(&[center.x, center.y, radii.x, radii.y]));
            if !usual(*start, 0.0) || !usual(*sweep, 360.0) {
                put("arc", list(&[*start, *sweep]));
            }
            if !usual(*hole, 0.0) {
                put("hole", n(*hole));
            }
        }
        Shape::Ngon {
            center,
            radius,
            n: count,
            corner,
            inner,
            notch,
        } => {
            put("ngon", list(&[center.x, center.y, *radius]));
            put("n", count.to_string());
            for (key, value, was) in [
                ("corner", corner, 0.0),
                ("inner", inner, 1.0),
                ("notch", notch, 0.0),
            ] {
                if !usual(*value, was) {
                    put(key, n(*value));
                }
            }
        }
        Shape::Lobes {
            center,
            radius,
            n: count,
            depth,
        } => {
            put("lobes", list(&[center.x, center.y, *radius]));
            put("n", count.to_string());
            put("depth", n(*depth));
        }
        Shape::Tear {
            center,
            radius,
            tip,
        } => {
            put("tear", list(&[center.x, center.y, *radius]));
            put("tip", n(*tip));
        }
        Shape::Path { subs, winding } => {
            let path = bare(subs);
            put("path", quoted(&path_text(&path, PLACES)));
            if *winding == Winding::EvenOdd {
                put("winding", "\"evenodd\"".into());
            }
            let rounds: Vec<String> = subs
                .iter()
                .flat_map(|s| &s.knots)
                .enumerate()
                .filter(|(_, k)| !usual(k.round, 0.0))
                .map(|(i, k)| format!("[{i}, {}]", n(k.round)))
                .collect();
            if !rounds.is_empty() {
                put("round", format!("[{}]", rounds.join(", ")));
            }
            // How two handles are tied is read from where they are, but for a corner
            // that happens to be smooth.
            let told = Sub::all_of(&path);
            let told = told.iter().flat_map(|s| &s.knots);
            let loose: Vec<String> = subs
                .iter()
                .flat_map(|s| &s.knots)
                .zip(told)
                .enumerate()
                .filter(|(_, (own, told))| own.tie == Tie::Corner && told.tie != Tie::Corner)
                .map(|(i, _)| i.to_string())
                .collect();
            if !loose.is_empty() {
                put("corners", format!("[{}]", loose.join(", ")));
            }
        }
        Shape::Text(text) => {
            put("text", quoted(&text.text));
            put("at", list(&[text.at.x, text.at.y]));
            put("size", n(text.size));
            if !usual(text.weight, 400.0) {
                put("weight", n(text.weight));
            }
            if text.face == Face::Mono {
                put("face", "\"mono\"".into());
            }
            match text.align {
                Align::Start => {}
                Align::Center => put("align", "\"center\"".into()),
                Align::End => put("align", "\"end\"".into()),
            }
        }
    }
}

fn paint(paint: &Paint) -> String {
    match paint {
        Paint::None => "\"none\"".into(),
        Paint::Flat(ink) => format!("\"{ink}\""),
        Paint::Gradient(g) => {
            let stops: Vec<String> = g
                .stops
                .iter()
                .map(|s| format!("[{}, \"{}\"]", n(s.at), s.ink))
                .collect();
            let (x, y) = g.center;
            let way = match g.sweep {
                Sweep::Linear => format!("linear = {}", n(g.angle)),
                Sweep::Radial => format!("radial = {}", list(&[x, y, g.radius])),
                Sweep::Conic => format!("conic = {}", list(&[x, y, g.angle])),
                Sweep::Along => "along = true".into(),
            };
            format!("{{ {way}, stops = [{}] }}", stops.join(", "))
        }
    }
}

fn stroke(s: &Stroke) -> String {
    let mut parts = vec![
        format!("paint = {}", paint(&s.paint)),
        format!("width = {}", n(s.width)),
    ];
    if s.cap != Cap::Round {
        parts.push(format!("cap = \"{}\"", cap_name(s.cap)));
    }
    if s.join != Join::Round {
        parts.push(format!("join = \"{}\"", join_name(s.join)));
    }
    if s.side != Side::Center {
        parts.push(format!("side = \"{}\"", side_name(s.side)));
    }
    if let Some((on, off)) = s.dash {
        parts.push(format!("dash = {}", list(&[on, off])));
    }
    if !usual(s.offset, 0.0) {
        parts.push(format!("offset = {}", n(s.offset)));
    }
    format!("{{ {} }}", parts.join(", "))
}

fn effect(e: &Effect) -> String {
    let spec = e.kind.spec();
    let mut parts = vec![format!("do = \"{}\"", spec.key)];
    for (field, value) in spec.fields.iter().zip(e.values) {
        parts.push(format!("{} = {}", field.key, n(value)));
    }
    if !e.on {
        parts.push("off = true".into());
    }
    format!("{{ {} }}", parts.join(", "))
}

/// The word for a cap.
#[must_use]
pub const fn cap_name(cap: Cap) -> &'static str {
    match cap {
        Cap::Round => "round",
        Cap::Butt => "butt",
        Cap::Square => "square",
    }
}

/// The word for a join.
#[must_use]
pub const fn join_name(join: Join) -> &'static str {
    match join {
        Join::Round => "round",
        Join::Miter => "miter",
        Join::Bevel => "bevel",
    }
}

/// The word for the side of an edge a line is on.
#[must_use]
pub const fn side_name(side: Side) -> &'static str {
    match side {
        Side::Center => "center",
        Side::Inside => "inside",
        Side::Outside => "outside",
    }
}

/// A table that is read key by key, so what is left over can be told.
pub(crate) struct Reader<'a> {
    table: Table,
    /// Where it is, to say in what a mistake is.
    place: &'a str,
    notes: &'a mut Vec<String>,
}

type Read<T> = Result<T, String>;

impl<'a> Reader<'a> {
    pub(crate) fn new(table: Table, place: &'a str, notes: &'a mut Vec<String>) -> Self {
        Self {
            table,
            place,
            notes,
        }
    }

    pub(crate) fn wrong<T>(&self, key: &str, wants: &str) -> Read<T> {
        Err(format!("{}: `{key}` has to be {wants}", self.place))
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.table.contains_key(key)
    }

    pub(crate) fn take(&mut self, key: &str) -> Option<Value> {
        self.table.remove(key)
    }

    pub(crate) fn number(&mut self, key: &str) -> Read<Option<f64>> {
        match self.take(key) {
            None => Ok(None),
            Some(value) => match as_number(&value) {
                Some(v) => Ok(Some(v)),
                None => self.wrong(key, "a number"),
            },
        }
    }

    pub(crate) fn number_or(&mut self, key: &str, usual: f64) -> Read<f64> {
        Ok(self.number(key)?.unwrap_or(usual))
    }

    pub(crate) fn text(&mut self, key: &str) -> Read<Option<String>> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            Some(_) => self.wrong(key, "a text"),
        }
    }

    pub(crate) fn flag(&mut self, key: &str) -> Read<bool> {
        match self.take(key) {
            None => Ok(false),
            Some(Value::Boolean(b)) => Ok(b),
            Some(_) => self.wrong(key, "true or false"),
        }
    }

    pub(crate) fn numbers<const N: usize>(&mut self, key: &str) -> Read<Option<[f64; N]>> {
        let Some(value) = self.take(key) else {
            return Ok(None);
        };
        let all: Option<Vec<f64>> = value
            .as_array()
            .and_then(|a| a.iter().map(as_number).collect());
        match all.and_then(|a| <[f64; N]>::try_from(a).ok()) {
            Some(all) => Ok(Some(all)),
            None => self.wrong(key, &format!("{N} numbers")),
        }
    }

    pub(crate) fn array(&mut self, key: &str) -> Read<Vec<Value>> {
        match self.take(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(all)) => Ok(all),
            Some(_) => self.wrong(key, "a list"),
        }
    }

    pub(crate) fn table(&mut self, key: &str) -> Read<Option<Table>> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Table(t)) => Ok(Some(t)),
            Some(_) => self.wrong(key, "a table"),
        }
    }

    /// One of a few words.
    fn word<T>(&mut self, key: &str, usual: T, named: impl Fn(&str) -> Option<T>) -> Read<T> {
        match self.text(key)? {
            None => Ok(usual),
            Some(word) => match named(&word) {
                Some(one) => Ok(one),
                None => Err(format!("{}: `{key}` has no \"{word}\"", self.place)),
            },
        }
    }

    /// Tells of the keys nobody took.
    pub(crate) fn done(self) {
        for key in self.table.keys() {
            self.notes.push(format!("{}: `{key}`", self.place));
        }
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "a whole number in a drawing is small"
)]
pub(crate) fn as_number(value: &Value) -> Option<f64> {
    match value {
        Value::Float(f) if f.is_finite() => Some(*f),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

/// Reads a file. Gives the document, and what in the file this version does not know
/// and would lose if it wrote it.
///
/// # Errors
/// When it is not TOML, or something in it is not what its key takes. The text says
/// where.
pub fn read(text: &str) -> Result<(Document, Vec<String>), String> {
    let table: Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let mut notes = Vec::new();
    let mut top = Reader::new(table, "the file", &mut notes);
    match top.take("estela") {
        Some(Value::Integer(v)) if v <= VERSION => {}
        Some(Value::Integer(v)) => {
            return Err(format!(
                "it was written by a newer Estela (format {v}, and this one reads {VERSION})"
            ));
        }
        _ => return Err("it is not a file of Estela's: it has no `estela = 1`".into()),
    }
    let mut document = Document {
        name: top.text("name")?.unwrap_or_else(|| "Untitled".into()),
        ..Document::default()
    };
    let family = top.table("family")?;
    let palette = top.table("palette")?;
    let boards = top.array("board")?;
    top.done();
    if let Some(table) = family {
        document.family = read_family(table, "family", &mut notes)?;
    }
    if let Some(table) = palette {
        document.palette = read_palette(table)?;
    }
    for board in boards {
        let board = read_board(&mut document, board, &mut notes)?;
        document.boards.push(Arc::new(board));
    }
    Ok((document, notes))
}

pub(crate) fn read_family(table: Table, place: &str, notes: &mut Vec<String>) -> Read<Family> {
    let mut reader = Reader::new(table, place, notes);
    let was = Family::default();
    let family = Family {
        grid: reader.number_or("grid", was.grid)?,
        stroke: reader.number_or("stroke", was.stroke)?,
        melt: reader.number_or("melt", was.melt)?,
        moat: reader.number_or("moat", was.moat)?,
    };
    if family.grid <= 0.0 || family.stroke <= 0.0 || family.melt < 0.0 || family.moat < 0.0 {
        return Err(format!("{place}: its numbers have to be over zero"));
    }
    reader.done();
    Ok(family)
}

fn read_palette(table: Table) -> Read<Vec<Swatch>> {
    let one = |(name, value): (String, Value)| {
        let color = |v: &Value| v.as_str().and_then(Rgba::parse);
        let both = match value {
            Value::Array(pair) if pair.len() == 2 => color(&pair[0]).zip(color(&pair[1])),
            other => color(&other).map(|c| (c, c)),
        };
        match both {
            Some((light, dark)) => Ok(Swatch { name, light, dark }),
            None => Err(format!(
                "palette: `{name}` has to be two colours, light and dark"
            )),
        }
    };
    table.into_iter().map(one).collect()
}

fn read_board(document: &mut Document, value: Value, notes: &mut Vec<String>) -> Read<Board> {
    let Value::Table(table) = value else {
        return Err("a `board` has to be a table".into());
    };
    let name = table.get("name").and_then(Value::as_str).unwrap_or("Board");
    let place = format!("board \"{name}\"");
    let mut board = Board::new(document.fresh(), name, 0.0, 0.0);
    let mut reader = Reader::new(table, &place, notes);
    reader.take("name");
    let [width, height] = reader.numbers("size")?.unwrap_or([512.0, 512.0]);
    if !(1.0..=100_000.0).contains(&width) || !(1.0..=100_000.0).contains(&height) {
        return reader.wrong("size", "between 1 and 100000");
    }
    (board.width, board.height) = (width, height);
    board.group = reader.text("group")?.unwrap_or_default();
    board.icon = reader.flag("icon")?;
    if let Some(value) = reader.take("ground") {
        let where_at = format!("board \"{}\"", board.name);
        board.ground = read_paint(&value).map_err(|e| format!("{where_at}, ground: {e}"))?;
    }
    let symmetry = reader.table("symmetry")?;
    let trace = reader.table("trace")?;
    let nodes = reader.array("nodes")?;
    let poses = reader.array("pose")?;
    let motion = reader.table("motion")?;
    reader.done();
    if let Some(table) = symmetry {
        let sym_place = format!("{place}, symmetry");
        let mut reader = Reader::new(table, &sym_place, notes);
        board.symmetry = Symmetry {
            around: count(reader.number_or("around", 1.0)?, 64),
            mirror: reader.flag("mirror")?,
        };
        reader.done();
    }
    if let Some(table) = trace {
        let trace_place = format!("{place}, trace");
        let mut reader = Reader::new(table, &trace_place, notes);
        let path = reader.text("path")?.unwrap_or_default();
        let [x, y] = reader.numbers("at")?.unwrap_or([0.0, 0.0]);
        let [tw, th] = reader.numbers("size")?.unwrap_or([width, height]);
        let mut t = Trace::new(path, tw, th);
        t.x = x;
        t.y = y;
        t.opacity = reader.number_or("opacity", 0.5)?.clamp(0.0, 1.0);
        t.hidden = reader.flag("hidden")?;
        t.locked = reader.flag("locked")?;
        reader.done();
        board.trace = Some(t);
    }
    // The ids of the file, and the ones they have here.
    let mut ids: HashMap<i64, Id> = HashMap::new();
    for (i, value) in nodes.into_iter().enumerate() {
        let place = format!("{place}, node {}", i + 1);
        let id = document.fresh();
        let node = read_node(document, value, &place, id, &mut ids, notes)?;
        board.nodes.push(Arc::new(node));
    }
    board.motion = read_motion(document, poses, motion, &place, &mut ids, notes)?;
    Ok(board)
}

fn read_motion(
    document: &mut Document,
    poses: Vec<Value>,
    motion: Option<Table>,
    place: &str,
    ids: &mut HashMap<i64, Id>,
    notes: &mut Vec<String>,
) -> Read<Motion> {
    let mut out = Motion::default();
    for value in poses {
        let Value::Table(table) = value else {
            return Err(format!("{place}: a `pose` has to be a table"));
        };
        let pose_place = format!("{place}, pose");
        let mut reader = Reader::new(table, &pose_place, notes);
        let mut pose = Pose {
            id: document.fresh(),
            name: reader.text("name")?.unwrap_or_else(|| "Pose".into()),
            nodes: BTreeMap::new(),
        };
        let nodes = reader.array("nodes")?;
        reader.done();
        let place = format!("{place}, pose \"{}\"", pose.name);
        for value in nodes {
            let id = value.get("id").and_then(Value::as_integer);
            let Some(id) = id.and_then(|i| ids.get(&i)).copied() else {
                return Err(format!("{place}: a node's `id` is of none on the board"));
            };
            let node = read_node(document, value, &place, id, &mut HashMap::new(), notes)?;
            pose.nodes.insert(id, Arc::new(node));
        }
        out.poses.push(pose);
    }
    let Some(table) = motion else {
        return Ok(out);
    };
    let place = format!("{place}, motion");
    let mut reader = Reader::new(table, &place, notes);
    out.loops = reader.flag("loop")?;
    let steps = reader.array("steps")?;
    reader.done();
    for value in steps {
        let Value::Table(table) = value else {
            return Err(format!("{place}: a step has to be a table"));
        };
        let mut reader = Reader::new(table, &place, notes);
        let to = reader.text("to")?.unwrap_or_else(|| "rest".into());
        let pose = match out.poses.iter().find(|p| p.name == to) {
            Some(pose) => pose.id,
            None if to == "rest" => REST,
            None => return Err(format!("{place}: there is no pose \"{to}\"")),
        };
        let mut step = Step::to(pose);
        if let Some([stiffness, damping]) = reader.numbers("spring")? {
            step.ease = Ease::Spring { stiffness, damping };
        } else {
            step.ease = reader.word("ease", step.ease, Ease::named)?;
        }
        step.time = reader.number_or("time", step.time)?.max(0.0);
        step.hold = reader.number_or("hold", 0.0)?.max(0.0);
        reader.done();
        out.steps.push(step);
    }
    Ok(out)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "held between 1 and `most`"
)]
pub(crate) fn count(v: f64, most: u32) -> u32 {
    v.round().clamp(1.0, f64::from(most)) as u32
}

fn read_node(
    document: &mut Document,
    value: Value,
    place: &str,
    id: Id,
    ids: &mut HashMap<i64, Id>,
    notes: &mut Vec<String>,
) -> Read<Node> {
    let Value::Table(table) = value else {
        return Err(format!("{place} has to be a table"));
    };
    let mut reader = Reader::new(table, place, notes);
    if let Some(Value::Integer(own)) = reader.take("id") {
        ids.insert(own, id);
    }
    let name = reader.text("name")?;
    let mut children = Vec::new();
    let body = if reader.has("join") || reader.has("nodes") {
        let mut joint = reader.word("join", Joint::None, Joint::named)?;
        let by = reader.number("by")?;
        match (&mut joint, by) {
            (Joint::Melt(radius), Some(by)) => *radius = by.max(0.0),
            (Joint::Blend(steps), Some(by)) => *steps = count(by, 200),
            _ => {}
        }
        children = reader.array("nodes")?;
        Body::Group {
            nodes: Vec::new(),
            joint,
        }
    } else {
        Body::Shape(read_shape(&mut reader)?)
    };
    let kind = match &body {
        Body::Shape(shape) => shape.kind(),
        Body::Group { .. } => "group",
    };
    let mut node = Node::new(id, name.unwrap_or_else(|| kind.to_string()), body);
    if let Some(value) = reader.take("fill") {
        node.fill = read_paint(&value).map_err(|e| format!("{place}, fill: {e}"))?;
    }
    let stroke = reader.take("stroke");
    node.turn = reader.number_or("turn", 0.0)?;
    node.scale = reader.number_or("scale", 1.0)?.max(0.0);
    node.opacity = reader.number_or("opacity", 1.0)?.clamp(0.0, 1.0);
    node.glow = reader.number_or("glow", 0.0)?.max(0.0);
    node.delay = reader.number_or("delay", 0.0)?.max(0.0);
    node.pivot = reader.numbers("pivot")?.map(|[x, y]| Point::new(x, y));
    node.role = reader.word("role", Role::Line, Role::named)?;
    node.hidden = reader.flag("hidden")?;
    node.locked = reader.flag("locked")?;
    let effects = reader.array("effects")?;
    reader.done();
    if let Some(value) = stroke {
        node.stroke = Some(read_stroke(value, &format!("{place}, stroke"), notes)?);
    }
    for value in effects {
        node.effects
            .push(read_effect(value, &format!("{place}, effects"), notes)?);
    }
    for (i, value) in children.into_iter().enumerate() {
        let place = format!("{place}.{}", i + 1);
        let id = document.fresh();
        let child = read_node(document, value, &place, id, ids, notes)?;
        if let Body::Group { nodes, .. } = &mut node.body {
            nodes.push(Arc::new(child));
        }
    }
    Ok(node)
}

fn read_effect(value: Value, place: &str, notes: &mut Vec<String>) -> Read<Effect> {
    let Value::Table(table) = value else {
        return Err(format!("{place}: each has to be a table"));
    };
    let mut reader = Reader::new(table, place, notes);
    let kind = reader.text("do")?.unwrap_or_default();
    let Some(kind) = Kind::named(&kind) else {
        return Err(format!("{place}: there is no \"{kind}\""));
    };
    let mut effect = Effect::new(kind, Point::ZERO);
    effect.on = !reader.flag("off")?;
    for field in kind.spec().fields {
        if let Some(value) = reader.number(field.key)? {
            effect.set(field.key, value);
        }
    }
    reader.done();
    Ok(effect)
}

fn read_stroke(value: Value, place: &str, notes: &mut Vec<String>) -> Read<Stroke> {
    let Value::Table(table) = value else {
        return Err(format!("{place} has to be a table"));
    };
    let mut reader = Reader::new(table, place, notes);
    let mut stroke = Stroke::new(Ink::Own(Rgba::BLACK), 1.0);
    if let Some(value) = reader.take("paint") {
        stroke.paint = read_paint(&value).map_err(|e| format!("{place}: {e}"))?;
    }
    stroke.width = reader.number_or("width", 1.0)?.max(0.0);
    stroke.cap = reader.word("cap", Cap::Round, |w| {
        [Cap::Round, Cap::Butt, Cap::Square]
            .into_iter()
            .find(|c| cap_name(*c) == w)
    })?;
    stroke.join = reader.word("join", Join::Round, |w| {
        [Join::Round, Join::Miter, Join::Bevel]
            .into_iter()
            .find(|j| join_name(*j) == w)
    })?;
    stroke.side = reader.word("side", Side::Center, |w| {
        [Side::Center, Side::Inside, Side::Outside]
            .into_iter()
            .find(|s| side_name(*s) == w)
    })?;
    stroke.dash = reader
        .numbers("dash")?
        .map(|[on, off]| (on.max(0.0), off.max(0.0)));
    stroke.offset = reader.number_or("offset", 0.0)?;
    reader.done();
    Ok(stroke)
}

fn read_paint(value: &Value) -> Read<Paint> {
    let ink = |v: &Value| {
        v.as_str()
            .and_then(Ink::parse)
            .ok_or_else(|| format!("{v} is no colour"))
    };
    let table = match value {
        Value::String(s) if s == "none" => return Ok(Paint::None),
        Value::String(_) => return ink(value).map(Paint::Flat),
        Value::Table(table) => table,
        _ => return Err("it has to be a colour or a gradient".into()),
    };
    let numbers = |key: &str| -> Option<Vec<f64>> {
        table.get(key)?.as_array()?.iter().map(as_number).collect()
    };
    let mut gradient = Gradient::between(Ink::Own(Rgba::BLACK), Ink::Own(Rgba::WHITE));
    if let Some(angle) = table.get("linear").and_then(as_number) {
        (gradient.sweep, gradient.angle) = (Sweep::Linear, angle);
    } else if let Some([x, y, r]) = numbers("radial").as_deref() {
        (gradient.sweep, gradient.center, gradient.radius) = (Sweep::Radial, (*x, *y), *r);
    } else if let Some([x, y, a]) = numbers("conic").as_deref() {
        (gradient.sweep, gradient.center, gradient.angle) = (Sweep::Conic, (*x, *y), *a);
    } else if table.contains_key("along") {
        gradient.sweep = Sweep::Along;
    } else {
        return Err("a gradient is `linear`, `radial`, `conic` or `along`".into());
    }
    let stops = table.get("stops").and_then(Value::as_array);
    gradient.stops = stops
        .into_iter()
        .flatten()
        .map(|stop| {
            let pair = stop.as_array().filter(|p| p.len() == 2);
            let (at, color) = pair
                .and_then(|p| Some((as_number(&p[0])?, &p[1])))
                .ok_or("a stop is a place from 0 to 1 and a colour")?;
            Ok(Stop {
                at: at.clamp(0.0, 1.0),
                ink: ink(color)?,
            })
        })
        .collect::<Read<_>>()?;
    if gradient.stops.len() < 2 || gradient.stops.len() > crate::paint::MOST_STOPS {
        return Err("a gradient has from 2 to 8 stops".into());
    }
    Ok(Paint::Gradient(gradient))
}

fn read_shape(reader: &mut Reader<'_>) -> Read<Shape> {
    if let Some([x, y, w, h]) = reader.numbers("rect")? {
        let radii = match reader.take("radius") {
            None => [0.0; 4],
            Some(value) => {
                if let Some(r) = as_number(&value) {
                    [r; 4]
                } else {
                    let all: Option<Vec<f64>> = value
                        .as_array()
                        .and_then(|a| a.iter().map(as_number).collect());
                    match all.and_then(|a| <[f64; 4]>::try_from(a).ok()) {
                        Some(all) => all,
                        None => return reader.wrong("radius", "a number or four"),
                    }
                }
            }
        };
        return Ok(Shape::Rect {
            rect: Rect::new(x, y, x + w, y + h).abs(),
            radii: radii.map(|r| r.max(0.0)),
            smooth: reader.number_or("smooth", 0.0)?.clamp(0.0, 1.0),
        });
    }
    if let Some([x, y, rx, ry]) = reader.numbers("ellipse")? {
        let [start, sweep] = reader.numbers("arc")?.unwrap_or([0.0, 360.0]);
        return Ok(Shape::Ellipse {
            center: Point::new(x, y),
            radii: Vec2::new(rx.abs(), ry.abs()),
            start,
            sweep: sweep.clamp(-360.0, 360.0),
            hole: reader.number_or("hole", 0.0)?.clamp(0.0, 1.0),
        });
    }
    if let Some([x, y, radius]) = reader.numbers("ngon")? {
        return Ok(Shape::Ngon {
            center: Point::new(x, y),
            radius: radius.abs(),
            n: count(reader.number_or("n", 6.0)?, 200).max(3),
            corner: reader.number_or("corner", 0.0)?.max(0.0),
            inner: reader.number_or("inner", 1.0)?.clamp(0.0, 1.0),
            notch: reader.number_or("notch", 0.0)?.max(0.0),
        });
    }
    if let Some([x, y, radius]) = reader.numbers("lobes")? {
        return Ok(Shape::Lobes {
            center: Point::new(x, y),
            radius: radius.abs(),
            n: count(reader.number_or("n", 5.0)?, 200),
            depth: reader.number_or("depth", 0.1)?.clamp(0.0, 1.0),
        });
    }
    if let Some([x, y, radius]) = reader.numbers("tear")? {
        return Ok(Shape::Tear {
            center: Point::new(x, y),
            radius: radius.abs(),
            tip: reader.number_or("tip", 0.12)?.clamp(0.0, 1.0),
        });
    }
    if let Some(d) = reader.text("path")? {
        return read_path(reader, &d);
    }
    if let Some(text) = reader.text("text")? {
        let [x, y] = reader.numbers("at")?.unwrap_or([0.0; 2]);
        return Ok(Shape::Text(Text {
            at: Point::new(x, y),
            text,
            size: reader.number_or("size", 16.0)?.clamp(0.1, 10_000.0),
            weight: reader.number_or("weight", 400.0)?.clamp(100.0, 900.0),
            face: reader.word("face", Face::Sans, |w| match w {
                "sans" => Some(Face::Sans),
                "mono" => Some(Face::Mono),
                _ => None,
            })?,
            align: reader.word("align", Align::Start, |w| match w {
                "start" => Some(Align::Start),
                "center" => Some(Align::Center),
                "end" => Some(Align::End),
                _ => None,
            })?,
        }));
    }
    Err(format!(
        "{}: it is no shape. One has `rect`, `ellipse`, `ngon`, `lobes`, `tear`, `path` or `text`",
        reader.place
    ))
}

fn read_path(reader: &mut Reader<'_>, d: &str) -> Read<Shape> {
    let Ok(path) = BezPath::from_svg(d) else {
        return reader.wrong("path", "the text of an SVG path");
    };
    let mut subs = Sub::all_of(&path);
    let rounds = reader.array("round")?;
    let corners = reader.array("corners")?;
    let mut knots: Vec<&mut Knot> = subs.iter_mut().flat_map(|s| &mut s.knots).collect();
    let index = |v: &Value| v.as_integer().and_then(|i| usize::try_from(i).ok());
    for pair in &rounds {
        let pair = pair.as_array().filter(|p| p.len() == 2);
        let Some((i, round)) = pair.and_then(|p| Some((index(&p[0])?, as_number(&p[1])?))) else {
            return reader.wrong("round", "a list of knots and radii");
        };
        if let Some(knot) = knots.get_mut(i) {
            knot.round = round.max(0.0);
        }
    }
    for i in corners.iter().filter_map(index) {
        if let Some(knot) = knots.get_mut(i) {
            knot.tie = Tie::Corner;
        }
    }
    let winding = reader.word("winding", Winding::NonZero, |w| match w {
        "nonzero" => Some(Winding::NonZero),
        "evenodd" => Some(Winding::EvenOdd),
        _ => None,
    })?;
    Ok(Shape::Path { subs, winding })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &str = r##"estela = 1
name = "A \"test\""

[family]
grid = 24
stroke = 1.75
melt = 0.7
moat = 1.45

[palette]
"ink" = ["#0E1217", "#EEF2F7"]
"deep sea" = ["#003355", "#88CCFF80"]

[[board]]
name = "One"
group = "Marks"
size = [320, 200]
ground = { radial = [0.5, 0.5, 1], stops = [[0, "@ink/50"], [1, "#FFFFFF"]] }
symmetry = { around = 6, mirror = true }
nodes = [
  { id = 1, name = "Box", rect = [10, 10, 80.5, 40], radius = [4, 8, 4, 0], smooth = 1, fill = "@deep sea", turn = 12, opacity = 0.5 },
  { name = "Pie", ellipse = [40, 40, 20, 10], arc = [30, 270], hole = 0.5, fill = { linear = 90, stops = [[0, "#FF0000"], [0.5, "#00FF00"], [1, "#0000FF"]] }, glow = 12, delay = 0.25, pivot = [1, 2] },
  { name = "Both", join = "melt", by = 6, fill = "#102030", effects = [{ do = "around", x = 100, y = 100, count = 5, sweep = 360 }, { do = "grow", by = 2, off = true }], nodes = [
    { name = "Star", ngon = [10, 10, 8], n = 5, corner = 1, inner = 0.5, stroke = { paint = "@ink", width = 2, cap = "butt", join = "miter", side = "inside", dash = [4, 2], offset = 1 } },
    { name = "Tear", tear = [10, 30, 5], tip = 0.12, role = "drop", locked = true },
    { name = "Lobes", lobes = [10, 30, 5], n = 3, depth = 0.2, hidden = true },
  ] },
  { name = "Line", path = "M10 10L50 10C60 10 70 20 70 30Z", winding = "evenodd", round = [[0, 4]], corners = [1], stroke = { paint = { along = true, stops = [[0, "#000000"], [1, "@ink"]] }, width = 3 } },
  { name = "Word", text = "Hi\nyou", at = [5, 100], size = 24, weight = 650, face = "mono", align = "center", fill = "@ink" },
]

[[board.pose]]
name = "Far"
nodes = [
  { id = 1, name = "Box", rect = [100, 10, 80.5, 40], fill = "@deep sea", turn = 90 },
]

[board.motion]
loop = true
steps = [
  { to = "Far", spring = [260, 0.74], hold = 300 },
  { to = "rest", ease = "easeOut", time = 250, hold = 0 },
]
"##;

    #[test]
    fn a_file_is_read_and_written_the_same() {
        let (document, notes) = read(ALL).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        let written = write(&document);
        let (again, _) = read(&written).unwrap();
        assert_eq!(document, again);
        assert_eq!(written, write(&again));
        // The same lines, but for how an effect names its fields.
        for (own, out) in ALL.lines().zip(written.lines()) {
            if !own.contains("effects") && !own.contains("M10 10") {
                assert_eq!(own, out);
            }
        }
        let board = &document.boards[0];
        assert_eq!(board.motion.poses[0].nodes.len(), 1);
        assert!(
            board
                .node(*board.motion.poses[0].nodes.keys().next().unwrap())
                .is_some()
        );
    }

    #[test]
    fn what_it_does_not_know_is_told_and_not_lost_in_silence() {
        let text = ALL.replace("smooth = 1", "sparkle = 1");
        let (_, notes) = read(&text).unwrap();
        assert_eq!(notes, ["board \"One\", node 1: `sparkle`"]);
    }

    #[test]
    fn a_mistake_says_where_it_is() {
        let wrong = |from: &str, to: &str| read(&ALL.replace(from, to)).unwrap_err();
        assert_eq!(
            wrong("tear = [10, 30, 5]", "tear = [10, 30]"),
            "board \"One\", node 3.2: `tear` has to be 3 numbers"
        );
        assert!(wrong("estela = 1", "estela = 9").contains("newer"));
        assert!(wrong("estela = 1\n", "").contains("not a file of Estela's"));
        assert!(wrong("\"#102030\"", "\"blue-ish\"").contains("fill: \"blue-ish\" is no colour"));
        assert!(wrong("to = \"Far\"", "to = \"Near\"").contains("no pose \"Near\""));
        assert!(wrong("[palette]", "[palette").contains("line 10"));
    }

    #[test]
    fn board_trace_round_trips_and_omits_when_none() {
        let (mut document, notes) = read(ALL).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        assert_eq!(document.boards[0].trace, None);
        let without = write(&document);
        assert!(!without.contains("trace"));

        let mut trace = Trace::new("ref/sketch.png", 120.5, 80.25);
        trace.x = -10.0;
        trace.y = 20.5;
        trace.opacity = 0.35;
        trace.hidden = true;
        trace.locked = true;
        Arc::make_mut(&mut document.boards[0]).trace = Some(trace);

        let with_trace = write(&document);
        assert!(with_trace.contains("trace = { path = \"ref/sketch.png\""));
        let (again, notes) = read(&with_trace).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        assert_eq!(again.boards[0].trace, document.boards[0].trace);
        assert_eq!(with_trace, write(&again));
        let moved = write_with(&document, |path| format!("../{path}").into());
        assert!(moved.contains("trace = { path = \"../ref/sketch.png\""));

        // Removing trace returns the written TOML to byte-for-byte identical output.
        let mut cleared = document;
        Arc::make_mut(&mut cleared.boards[0]).trace = None;
        assert_eq!(write(&cleared), without);
    }
}
