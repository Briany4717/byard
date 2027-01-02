//! What the lists at the left show: the layers of the board in front, and the boards of
//! the document.

use std::sync::Arc;

use byard::render::{
    AttachCtx, CursorIcon, Event, EventCtx, Handled, Layout, NativeView, RenderCtx,
};
use byard_core::platform::{EventKind, PointerButton};
use estela_core::doc::{Body, Id, Joint, Node, Role};
use estela_core::motion::REST;
use estela_core::ops::{self, Beside};
use estela_core::shape::Shape;

use crate::sheet::tools::Tool;
use crate::studio::{Inner, Studio};

/// A row of the layers, the one at the front first.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "what a row shows, one by one"
)]
pub struct LayerRow {
    /// Which node.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// Its icon.
    pub icon: String,
    /// How many groups it is in.
    pub depth: i64,
    /// Whether it holds others.
    pub group: bool,
    /// Whether what it holds is listed.
    pub open: bool,
    /// Whether it is chosen.
    pub chosen: bool,
    /// Whether the pointer is over it on the sheet.
    pub near: bool,
    /// Whether it is not drawn.
    pub hidden: bool,
    /// Whether the sheet lets it be.
    pub locked: bool,
    /// Whether a group over it is hidden or locked, which it goes by.
    pub quiet: bool,
    /// What it is of an icon, when it is not a line.
    pub role: String,
    /// How many effects it has.
    pub effects: i64,
    /// Where what is dragged over it would go: `over`, `under` or `inside` it, or
    /// nothing.
    pub drop: String,
}

/// The layers of the board in front.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct Layers {
    /// The board.
    pub board: i64,
    /// Its rows.
    pub rows: Vec<LayerRow>,
}

/// A board in the list.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct BoardRow {
    /// Which it is.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// The part of the list it is in.
    pub section: String,
    /// Whether it is an icon.
    pub icon: bool,
    /// How wide it is.
    pub width: f64,
    /// How high it is.
    pub height: f64,
    /// Whether it is the one in front.
    pub front: bool,
}

/// The boards of the document.
#[derive(Debug, Clone, PartialEq, Default, byard::IntoHostValue)]
pub struct Boards {
    /// Each one.
    pub rows: Vec<BoardRow>,
    /// The names of the parts they are in, in order.
    pub sections: Vec<String>,
    /// How far down them the one in front is, from 0 to 1.
    pub at: f64,
}

/// The icon of a layer.
#[must_use]
pub fn icon_of(node: &Node) -> &'static str {
    match &node.body {
        Body::Group { joint, .. } => match joint {
            Joint::None => "folder",
            Joint::Mask => "mask",
            Joint::Blend(_) => "steps",
            Joint::Melt(_) => "drops",
            _ => "union",
        },
        Body::Shape(shape) => match shape {
            Shape::Rect { .. } => "rect",
            Shape::Ellipse { .. } => "ellipse",
            Shape::Ngon { inner, .. } if *inner < 0.999 => "star",
            Shape::Ngon { .. } => "ngon",
            Shape::Lobes { .. } => "lobes",
            Shape::Tear { .. } => "droplet",
            Shape::Path { .. } => "path",
            Shape::Text(_) => "text",
        },
    }
}

/// The layers as they are now.
#[must_use]
pub fn layers(inner: &Inner) -> Layers {
    let Some(board) = inner.session.board() else {
        return Layers::default();
    };
    let view = &inner.session.view;
    // In a pose a node may have another paint, but the pile is the drawing's.
    let posed = (view.pose != REST).then(|| inner.session.seen()).flatten();
    let nodes = posed.as_ref().map_or(&board.nodes, |b| &b.nodes);
    // What is chosen in a group that is closed opens it.
    let above: Vec<Id> = view.chosen.iter().flat_map(|id| board.above(*id)).collect();
    let mut rows = Vec::new();
    let mut put = Lister {
        inner,
        above: &above,
        rows: &mut rows,
    };
    put.list(nodes, 0, false);
    Layers {
        board: i64::from(board.id),
        rows,
    }
}

struct Lister<'a> {
    inner: &'a Inner,
    above: &'a [Id],
    rows: &'a mut Vec<LayerRow>,
}

impl Lister<'_> {
    fn list(&mut self, nodes: &[Arc<Node>], depth: i64, quiet: bool) {
        let view = &self.inner.session.view;
        for node in nodes.iter().rev() {
            let group = node.shape().is_none();
            let open =
                group && (self.inner.opened.contains(&node.id) || self.above.contains(&node.id));
            self.rows.push(LayerRow {
                id: i64::from(node.id),
                name: crate::studio::text(&node.name),
                icon: icon_of(node).into(),
                depth,
                group,
                open,
                chosen: view.chosen.contains(&node.id),
                near: self.inner.hover == node.id,
                hidden: node.hidden,
                locked: node.locked,
                quiet: quiet || node.hidden,
                role: if node.role == Role::Line {
                    String::new()
                } else {
                    node.role.name().into()
                },
                effects: i64::try_from(node.effects.len()).unwrap_or(0),
                drop: match self.inner.carried {
                    Some((to, Beside::Over)) if to == node.id => "over",
                    Some((to, Beside::Under)) if to == node.id => "under",
                    Some((to, Beside::Inside)) if to == node.id => "inside",
                    _ => "",
                }
                .into(),
            });
            if open {
                self.list(node.children(), depth + 1, quiet || node.hidden);
            }
        }
    }
}

/// The boards as they are now.
#[must_use]
pub fn boards(inner: &Inner) -> Boards {
    let front = inner.session.view.board;
    let mut sections: Vec<String> = Vec::new();
    let rows: Vec<BoardRow> = inner
        .session
        .document()
        .boards
        .iter()
        .map(|b| {
            if !sections.contains(&b.group) {
                sections.push(crate::studio::text(&b.group));
            }
            BoardRow {
                id: i64::from(b.id),
                name: crate::studio::text(&b.name),
                section: crate::studio::text(&b.group),
                icon: b.icon,
                width: b.width,
                height: b.height,
                front: b.id == front,
            }
        })
        .collect();
    let mut in_order = sections
        .iter()
        .flat_map(|s| rows.iter().filter(move |r| r.section == *s));
    #[allow(clippy::cast_precision_loss, reason = "a share of a list")]
    let at = in_order.position(|r| r.front).unwrap_or(0) as f64 / rows.len().max(1) as f64;
    Boards { rows, sections, at }
}

/// How high a row of the layers is, which the view draws them at.
const ROW: f32 = 30.0;

/// `LayerPress`, the ground of a row of the layers. It draws nothing: it is there for
/// what a view is not told, which keys are held as it is pressed, and to carry a layer
/// to another place of the pile.
#[byard::native_view(name = "LayerPress")]
#[derive(Default)]
pub struct LayerPress {
    /// The layer.
    #[prop]
    node: f32,
    studio: Option<Arc<Studio>>,
    /// Where it was pressed, until it is let go.
    from: Option<f32>,
}

impl NativeView for LayerPress {
    fn attach(&mut self, cx: &AttachCtx<'_>) {
        self.studio = cx.shared::<Studio>();
    }

    fn render(&mut self, _layout: Layout, _cx: &mut RenderCtx<'_>) {}

    fn on_event(&mut self, event: &Event, _layout: Layout, cx: &mut EventCtx) -> Handled {
        let Some(studio) = &self.studio else {
            return Handled::No;
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "an id the view was given"
        )]
        let node = self.node as Id;
        let held = event.modifiers;
        match event.kind {
            EventKind::PointerDown if !matches!(event.button, Some(PointerButton::Right)) => {
                self.from = Some(event.local.1);
                cx.capture_pointer();
                studio.change(|i| i.choose(node, held.mod_held(), held.shift));
            }
            EventKind::PointerMove | EventKind::Hover => {
                let Some(from) = self.from else {
                    if studio.lock().hover != node {
                        studio.change(|i| i.hover = node);
                    }
                    return Handled::Yes;
                };
                if (event.local.1 - from).abs() > 5.0 || studio.lock().carried.is_some() {
                    cx.set_cursor(CursorIcon::Grabbing);
                    studio.change(|i| i.carry(node, event.local.1));
                }
            }
            EventKind::PointerUp => {
                let pressed = self.from.take().is_some();
                if studio.lock().carried.is_some() {
                    studio.change(|i| i.put_down(node));
                } else if pressed && !held.shift && !held.mod_held() {
                    // It was held to be carried with the others, and was only pressed.
                    if studio.lock().session.view.chosen.len() > 1 {
                        studio.change(|i| i.session.look(|v, _| v.choose(vec![node])));
                    }
                }
            }
            EventKind::PointerExit => {
                if studio.lock().hover == node {
                    studio.change(|i| i.hover = 0);
                }
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }
}

impl Inner {
    /// Chooses layer `node`: with `more` as well as what is chosen, or not when it is,
    /// and with `span` all from the last that was chosen up to it.
    pub fn choose(&mut self, node: Id, more: bool, span: bool) {
        let rows = layers(self).rows;
        let place = |id: Id| rows.iter().position(|r| r.id == i64::from(id));
        let last = self.session.view.chosen.last().copied();
        let between = last.and_then(place).zip(place(node)).filter(|_| span);
        let chosen = self.session.view.chosen.contains(&node);
        self.take(Tool::Select);
        self.session.look(|v, d| {
            let mut ids = crate::studio::ids_copy(&v.chosen);
            if let Some((a, b)) = between {
                let all = rows[a.min(b)..=a.max(b)].iter();
                let all = all.filter_map(|r| Id::try_from(r.id).ok());
                let new: Vec<Id> = all.filter(|id| !ids.contains(id)).collect();
                ids.extend(new);
            } else if more && chosen {
                ids.retain(|id| *id != node);
            } else if more {
                ids.push(node);
            } else if !chosen {
                // One of several that is pressed may be carried with the rest.
                ids = vec![node];
            }
            v.choose(ids);
            // What is in a group is reached on the sheet from in there.
            let above = d.board(v.board).map(|b| b.above(node));
            v.inside = above.and_then(|a| a.last().copied()).unwrap_or(0);
        });
    }

    /// Layer `node` is carried to `y`, from the top of its own row.
    fn carry(&mut self, node: Id, y: f32) {
        let rows = layers(self).rows;
        let Some(own) = rows.iter().position(|r| r.id == i64::from(node)) else {
            return;
        };
        let far = y / ROW;
        #[allow(clippy::cast_possible_truncation, reason = "a few rows")]
        let by = far.floor() as isize;
        let last = rows.len() - 1;
        let to = own.saturating_add_signed(by).min(last);
        let part = if own.checked_add_signed(by).is_none() {
            0.0
        } else if own.saturating_add_signed(by) > last {
            1.0
        } else {
            far - far.floor()
        };
        let row = &rows[to];
        let at = match part {
            p if row.group && (0.3..0.7).contains(&p) => Beside::Inside,
            p if p < 0.5 => Beside::Over,
            // Under a group that is open is over what it holds.
            _ if row.open => Beside::Inside,
            _ => Beside::Under,
        };
        self.carried = Id::try_from(row.id).ok().map(|id| (id, at));
    }

    /// What was carried is put where it is.
    fn put_down(&mut self, node: Id) {
        let Some((to, at)) = self.carried.take() else {
            return;
        };
        let mut ids = crate::studio::ids_copy(&self.session.view.chosen);
        if !ids.contains(&node) {
            ids = vec![node];
        }
        self.edit("Move the layer", "", |board, _, e| {
            ops::put(board, &ids, to, at, e);
        });
    }
}
