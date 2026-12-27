//! What a drawing is: a document with its colours and its boards, and the shapes on
//! each.
//!
//! Everything is held behind `Arc` and never changed where it is: a change makes the
//! nodes it touches again and shares the rest. So a step of the undo is a document,
//! and costs what was changed.

use std::collections::BTreeMap;
use std::sync::Arc;

use kurbo::{Point, Rect, Vec2};

use crate::effect::Effect;
use crate::motion::Motion;
use crate::paint::{Ink, Paint, Rgba, Stroke};
use crate::shape::Shape;

/// Which node or board something is, for as long as its document is open.
pub type Id = u32;

/// A colour of the document, with one for each scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swatch {
    /// Its name, which is how a theme and a shape call it.
    pub name: String,
    /// On a light ground.
    pub light: Rgba,
    /// On a dark one.
    pub dark: Rgba,
}

impl Swatch {
    /// The one for a scheme.
    #[must_use]
    pub const fn on(&self, dark: bool) -> Rgba {
        if dark { self.dark } else { self.light }
    }
}

/// The numbers the icons of a family share (RFC-0091 §1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Family {
    /// The side of the square an icon is drawn in.
    pub grid: f64,
    /// How wide a line is at weight 400.
    pub stroke: f64,
    /// The radius lines join with where they meet.
    pub melt: f64,
    /// How far a drop keeps the lines from it.
    pub moat: f64,
}

impl Default for Family {
    /// Byard Icons' own.
    fn default() -> Self {
        Self {
            grid: 24.0,
            stroke: 1.75,
            melt: 0.7,
            moat: 1.45,
        }
    }
}

/// How the shapes of a group are put together.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Joint {
    /// Each on its own.
    #[default]
    None,
    /// All of them one shape.
    Union,
    /// The first less the rest.
    Subtract,
    /// What all of them cover.
    Intersect,
    /// What an odd number of them covers.
    Exclude,
    /// One shape that flows from each to the next where they are near, by this
    /// radius.
    Melt(f64),
    /// The first and the last, and so many steps from one to the other.
    Blend(u32),
    /// All but the first, seen through it.
    Mask,
}

impl Joint {
    /// Its word in a file and in the panel.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Union => "union",
            Self::Subtract => "subtract",
            Self::Intersect => "intersect",
            Self::Exclude => "exclude",
            Self::Melt(_) => "melt",
            Self::Blend(_) => "blend",
            Self::Mask => "mask",
        }
    }

    /// The one called `name`, with its usual number.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "union" => Self::Union,
            "subtract" => Self::Subtract,
            "intersect" => Self::Intersect,
            "exclude" => Self::Exclude,
            "melt" => Self::Melt(8.0),
            "blend" => Self::Blend(6),
            "mask" => Self::Mask,
            _ => return None,
        })
    }

    /// Whether what it makes is one shape with one paint.
    #[must_use]
    pub const fn is_one(self) -> bool {
        !matches!(self, Self::None | Self::Blend(_) | Self::Mask)
    }
}

/// What a shape is of an icon (RFC-0091 §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Role {
    /// A line of it, or a part filled as the lines are.
    #[default]
    Line,
    /// The one part that can take a light, which the lines keep clear of.
    Drop,
    /// A drop that is joined to the lines.
    Joined,
    /// A drop that is the part of the first line's body inside of this shape.
    Inside,
}

impl Role {
    /// Its word.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Drop => "drop",
            Self::Joined => "joined",
            Self::Inside => "inside",
        }
    }

    /// The one called `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        [Self::Line, Self::Drop, Self::Joined, Self::Inside]
            .into_iter()
            .find(|r| r.name() == name)
    }
}

/// What a node is.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// A shape.
    Shape(Shape),
    /// Others together.
    Group {
        /// What it holds, the first at the back.
        nodes: Vec<Arc<Node>>,
        /// How they are put together.
        joint: Joint,
    },
}

/// A shape or a group on a board.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Which it is.
    pub id: Id,
    /// Its name.
    pub name: String,
    /// What it is.
    pub body: Body,
    /// What it is filled with. On a group that is one shape, what that is filled
    /// with, and the first shape's when there is none.
    pub fill: Paint,
    /// Its line.
    pub stroke: Option<Stroke>,
    /// How far it is turned about its pivot, in degrees.
    pub turn: f64,
    /// How large it is beside what it was drawn, about its pivot.
    pub scale: f64,
    /// The point it turns about, or its middle when there is none.
    pub pivot: Option<Point>,
    /// How much of it is seen, from 0 to 1.
    pub opacity: f64,
    /// How far light goes round it.
    pub glow: f64,
    /// What is done to it, in order.
    pub effects: Vec<Effect>,
    /// What it is of an icon.
    pub role: Role,
    /// How long after the first it moves from a pose to the next, as a share of the
    /// time that takes.
    pub delay: f64,
    /// Whether it is not drawn.
    pub hidden: bool,
    /// Whether the sheet lets it be.
    pub locked: bool,
}

impl Node {
    /// A node of `body`, painted with nothing.
    #[must_use]
    pub fn new(id: Id, name: impl Into<String>, body: Body) -> Self {
        Self {
            id,
            name: name.into(),
            body,
            fill: Paint::None,
            stroke: None,
            turn: 0.0,
            scale: 1.0,
            pivot: None,
            opacity: 1.0,
            glow: 0.0,
            effects: Vec::new(),
            role: Role::Line,
            delay: 0.0,
            hidden: false,
            locked: false,
        }
    }

    /// What it holds, for a group.
    #[must_use]
    pub fn children(&self) -> &[Arc<Self>] {
        match &self.body {
            Body::Group { nodes, .. } => nodes,
            Body::Shape(_) => &[],
        }
    }

    /// Its shape, when it is one.
    #[must_use]
    pub const fn shape(&self) -> Option<&Shape> {
        match &self.body {
            Body::Shape(shape) => Some(shape),
            Body::Group { .. } => None,
        }
    }

    /// Moves it and all it holds.
    pub fn shift(&mut self, by: Vec2) {
        match &mut self.body {
            Body::Shape(shape) => shape.shift(by),
            Body::Group { nodes, .. } => {
                for node in nodes {
                    Arc::make_mut(node).shift(by);
                }
            }
        }
        if let Some(pivot) = &mut self.pivot {
            *pivot += by;
        }
        for effect in &mut self.effects {
            effect.shift(by);
        }
    }

    /// Calls `see` with it and with everything under it, the first at the back.
    pub fn walk<'a>(self: &'a Arc<Self>, see: &mut impl FnMut(&'a Arc<Self>)) {
        see(self);
        for child in self.children() {
            child.walk(see);
        }
    }
}

/// How a board is drawn on: what a line gives more of as it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Symmetry {
    /// How many times round the middle, 1 for one.
    pub around: u32,
    /// Whether each is mirrored too.
    pub mirror: bool,
}

impl Symmetry {
    /// Whether it does anything.
    #[must_use]
    pub const fn is_on(self) -> bool {
        self.around > 1 || self.mirror
    }
}

/// A picture under a board, to trace. It is a help to draw: it is in no picture and no
/// code that comes out.
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    /// Where its file is.
    pub path: String,
    /// Left edge on the board.
    pub x: f64,
    /// Top edge on the board.
    pub y: f64,
    /// How wide it is.
    pub width: f64,
    /// How high it is.
    pub height: f64,
    /// How much of it is seen, from 0 to 1.
    pub opacity: f64,
    /// Whether it is not drawn.
    pub hidden: bool,
    /// Whether a hand on the sheet leaves it where it is.
    pub locked: bool,
}

impl Trace {
    /// A picture at the origin with half opacity.
    #[must_use]
    pub fn new(path: impl Into<String>, width: f64, height: f64) -> Self {
        Self {
            path: path.into(),
            x: 0.0,
            y: 0.0,
            width,
            height,
            opacity: 0.5,
            hidden: false,
            locked: false,
        }
    }

    /// Another as it is.
    #[must_use]
    pub fn duplicate(&self) -> Self {
        Self {
            path: crate::paint::copy_text(&self.path),
            ..*self
        }
    }

    /// Where it is on the board.
    #[must_use]
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.x + self.width, self.y + self.height)
    }
}

/// One drawing: an icon, a picture, a screen's ornament.
#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    /// Which it is.
    pub id: Id,
    /// Its name.
    pub name: String,
    /// The part of the list it is in.
    pub group: String,
    /// How wide it is.
    pub width: f64,
    /// How high it is.
    pub height: f64,
    /// What is behind it.
    pub ground: Paint,
    /// Whether it is an icon, whose lines melt and have weights, and not a picture.
    pub icon: bool,
    /// What is on it, the first at the back.
    pub nodes: Vec<Arc<Node>>,
    /// How it is drawn on.
    pub symmetry: Symmetry,
    /// Its poses and the way through them.
    pub motion: Motion,
    /// An optional picture under the sheet to trace.
    pub trace: Option<Trace>,
}

impl Board {
    /// An empty one.
    #[must_use]
    pub fn new(id: Id, name: impl Into<String>, width: f64, height: f64) -> Self {
        Self {
            id,
            name: name.into(),
            group: String::new(),
            width,
            height,
            ground: Paint::None,
            icon: false,
            nodes: Vec::new(),
            symmetry: Symmetry::default(),
            motion: Motion::default(),
            trace: None,
        }
    }

    /// The node `id`, wherever it is.
    #[must_use]
    pub fn node(&self, id: Id) -> Option<&Arc<Node>> {
        find(&self.nodes, id)
    }

    /// The groups `id` is in, from the outside in.
    #[must_use]
    pub fn above(&self, id: Id) -> Vec<Id> {
        fn look(nodes: &[Arc<Node>], id: Id, way: &mut Vec<Id>) -> bool {
            nodes.iter().any(|node| {
                if node.id == id {
                    return true;
                }
                way.push(node.id);
                let found = look(node.children(), id, way);
                if !found {
                    way.pop();
                }
                found
            })
        }
        let mut way = Vec::new();
        look(&self.nodes, id, &mut way);
        way
    }

    /// Changes the node `id` with `change`. Says whether it is there.
    pub fn change(&mut self, id: Id, change: impl FnOnce(&mut Node)) -> bool {
        change_in(&mut self.nodes, id, change).is_none()
    }

    /// The list `id` is in and where in it, to change the list.
    pub fn place(&mut self, id: Id) -> Option<(&mut Vec<Arc<Node>>, usize)> {
        place_in(&mut self.nodes, id)
    }

    /// Takes the node `id` off the board.
    pub fn take(&mut self, id: Id) -> Option<Arc<Node>> {
        let (list, i) = self.place(id)?;
        Some(list.remove(i))
    }

    /// Calls `see` with every node, the first at the back and a group before what it
    /// holds.
    pub fn walk<'a>(&'a self, mut see: impl FnMut(&'a Arc<Node>)) {
        for node in &self.nodes {
            node.walk(&mut see);
        }
    }

    /// Its middle.
    #[must_use]
    pub const fn center(&self) -> Point {
        Point::new(self.width / 2.0, self.height / 2.0)
    }
}

/// The node `id` in `nodes` or in what they hold.
#[must_use]
pub fn find(nodes: &[Arc<Node>], id: Id) -> Option<&Arc<Node>> {
    nodes.iter().find_map(|node| {
        if node.id == id {
            Some(node)
        } else {
            find(node.children(), id)
        }
    })
}

/// Runs `change` on the node `id`, making again the ones it is in. Gives `change` back
/// when it is not there.
fn change_in<F: FnOnce(&mut Node)>(nodes: &mut [Arc<Node>], id: Id, change: F) -> Option<F> {
    let mut change = change;
    for node in nodes {
        if node.id == id {
            change(Arc::make_mut(node));
            return None;
        }
        // Looked for first, so a group without it is not made again.
        if find(node.children(), id).is_some() {
            if let Body::Group { nodes, .. } = &mut Arc::make_mut(node).body {
                {
                    let back = change_in(nodes, id, change)?;
                    change = back;
                }
            }
        }
    }
    Some(change)
}

fn place_in(nodes: &mut Vec<Arc<Node>>, id: Id) -> Option<(&mut Vec<Arc<Node>>, usize)> {
    if let Some(i) = nodes.iter().position(|n| n.id == id) {
        return Some((nodes, i));
    }
    let i = nodes
        .iter()
        .position(|n| find(n.children(), id).is_some())?;
    match &mut Arc::make_mut(&mut nodes[i]).body {
        Body::Group { nodes, .. } => place_in(nodes, id),
        Body::Shape(_) => None,
    }
}

/// Everything that is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// Its name.
    pub name: String,
    /// The numbers its icons share.
    pub family: Family,
    /// Its colours.
    pub palette: Vec<Swatch>,
    /// Its boards, in the order they are listed.
    pub boards: Vec<Arc<Board>>,
    /// The next node's or board's id.
    pub next: Id,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            name: String::from("Untitled"),
            family: Family::default(),
            palette: usual_palette(),
            boards: Vec::new(),
            next: 1,
        }
    }
}

/// The colours a new document has: ink and ground, and Byard's five lights.
#[must_use]
pub fn usual_palette() -> Vec<Swatch> {
    let c = |r, g, b| Rgba::rgb(r, g, b);
    [
        ("ink", c(0x0E, 0x12, 0x17), c(0xEE, 0xF2, 0xF7)),
        ("ground", c(0xFF, 0xFF, 0xFF), c(0x0B, 0x0E, 0x13)),
        ("azure", c(0x0A, 0x7B, 0xF0), c(0x2E, 0x9B, 0xFF)),
        ("verdant", c(0x00, 0xA5, 0x55), c(0x1B, 0xE6, 0x7E)),
        ("amber", c(0xC9, 0x86, 0x00), c(0xFF, 0xC0, 0x2E)),
        ("coral", c(0xE5, 0x28, 0x4A), c(0xFF, 0x51, 0x69)),
        ("violet", c(0x8B, 0x2E, 0xFF), c(0xA4, 0x5C, 0xFF)),
    ]
    .into_iter()
    .map(|(name, light, dark)| Swatch {
        name: name.to_string(),
        light,
        dark,
    })
    .collect()
}

impl Document {
    /// An id nothing else has.
    pub fn fresh(&mut self) -> Id {
        let id = self.next;
        self.next += 1;
        id
    }

    /// The board `id`.
    #[must_use]
    pub fn board(&self, id: Id) -> Option<&Arc<Board>> {
        self.boards.iter().find(|b| b.id == id)
    }

    /// The board `id`, to change it.
    pub fn board_mut(&mut self, id: Id) -> Option<&mut Board> {
        self.boards
            .iter_mut()
            .find(|b| b.id == id)
            .map(Arc::make_mut)
    }

    /// The colour `ink` is on a light or a dark ground. One of a name the palette has
    /// not is a grey that both show.
    #[must_use]
    pub fn color(&self, ink: &Ink, dark: bool) -> Rgba {
        match ink {
            Ink::Own(c) => *c,
            Ink::Named(name, a) => {
                let swatch = self.palette.iter().find(|s| s.name == *name);
                let c = swatch.map_or(Rgba::rgb(0x80, 0x80, 0x80), |s| s.on(dark));
                c.faded(f64::from(*a) / 255.0)
            }
        }
    }

    /// Gives `node` and all it holds ids of their own, as a copy needs. Says which
    /// each was.
    pub fn renumber(&mut self, node: &mut Arc<Node>, was: &mut BTreeMap<Id, Id>) {
        let node = Arc::make_mut(node);
        let id = self.fresh();
        was.insert(node.id, id);
        node.id = id;
        if let Body::Group { nodes, .. } = &mut node.body {
            for child in nodes {
                self.renumber(child, was);
            }
        }
    }

    /// Calls every colour of the palette named `was` by the name `now`.
    pub fn rename_swatch(&mut self, was: &str, now: &str) {
        for swatch in &mut self.palette {
            if swatch.name == was {
                swatch.name = now.to_string();
            }
        }
        self.each_ink(&mut |ink| {
            if let Ink::Named(name, _) = ink {
                if name == was {
                    *name = now.to_string();
                }
            }
        });
    }

    /// Calls `see` with every colour that is used, to change it.
    pub fn each_ink(&mut self, see: &mut impl FnMut(&mut Ink)) {
        fn node_inks(node: &mut Arc<Node>, see: &mut impl FnMut(&mut Ink)) {
            let node = Arc::make_mut(node);
            node.fill.inks_mut().for_each(&mut *see);
            if let Some(stroke) = &mut node.stroke {
                stroke.paint.inks_mut().for_each(&mut *see);
            }
            if let Body::Group { nodes, .. } = &mut node.body {
                for child in nodes {
                    node_inks(child, see);
                }
            }
        }
        for board in &mut self.boards {
            let board = Arc::make_mut(board);
            board.ground.inks_mut().for_each(&mut *see);
            for node in &mut board.nodes {
                node_inks(node, see);
            }
            for pose in &mut board.motion.poses {
                for node in pose.nodes.values_mut() {
                    node_inks(node, see);
                }
            }
        }
    }
}
