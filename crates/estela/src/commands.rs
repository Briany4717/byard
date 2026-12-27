//! The one list of what can be done: its name, its keys, when it can be done and what it
//! does. The menus, the keys, the bar of tools and the quick actions are all made from
//! it, so what one can do the others can too.

use estela_core::bend;
use estela_core::doc::{Board, Body, Document, Id, Joint, Role, Symmetry};
use estela_core::eval::Evaluator;
use estela_core::motion::{Pose, REST, Step};
use estela_core::ops::{self, Edge, Order};
use estela_core::paint::{Ink, Paint, Stroke};
use estela_core::session::View;
use estela_core::shape::{Shape, Tie};
use kurbo::{Affine, Vec2};

use crate::sheet::tools::Tool;
use crate::studio::{Inner, Look, Playing, ids_copy, text};

/// Something that can be done.
pub struct Command {
    /// Its word. One that starts with `window.` is done by the views: a panel that
    /// opens, or a file that is asked for.
    pub id: &'static str,
    /// Its name.
    pub name: &'static str,
    /// Its icon, or nothing.
    pub icon: &'static str,
    /// Its keys, as byld writes them, or nothing.
    pub keys: &'static str,
    /// The part of the list it is in.
    pub group: &'static str,
    /// Whether it can be done now.
    pub can: fn(&Inner) -> bool,
    /// Does it.
    pub run: fn(&mut Inner),
}

/// A command as the views show it.
#[derive(Debug, Clone, PartialEq, Eq, Default, byard::IntoHostValue)]
pub struct CommandRow {
    /// Its word.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its icon.
    pub icon: String,
    /// Its keys.
    pub keys: String,
    /// The same as this computer writes them.
    pub shown: String,
    /// The part of the list it is in.
    pub group: String,
    /// Whether it can be done now.
    pub can: bool,
}

const fn always(_: &Inner) -> bool {
    true
}
const fn open(i: &Inner) -> bool {
    i.open
}
fn board(i: &Inner) -> bool {
    i.open && i.session.board().is_some()
}
fn some(i: &Inner) -> bool {
    board(i) && !i.session.view.chosen.is_empty()
}
fn several(i: &Inner) -> bool {
    board(i) && i.session.view.chosen.len() > 1
}
fn three(i: &Inner) -> bool {
    board(i) && i.session.view.chosen.len() > 2
}
fn knots(i: &Inner) -> bool {
    board(i) && i.session.view.bent != 0 && !i.session.view.knots.is_empty()
}
fn thing(i: &Inner) -> bool {
    some(i) || knots(i)
}
fn boards(i: &Inner) -> bool {
    i.open && i.session.document().boards.len() > 1
}
fn grouped(i: &Inner) -> bool {
    let Some(b) = i.session.board() else {
        return false;
    };
    i.session
        .view
        .chosen
        .iter()
        .any(|id| b.node(*id).is_some_and(|n| n.shape().is_none()))
}
fn icon(i: &Inner) -> bool {
    i.session.board().is_some_and(|b| b.icon) && i.open
}
fn moves(i: &Inner) -> bool {
    i.session.board().is_some_and(|b| b.motion.steps.len() > 1) && i.open
}
fn has_pose(i: &Inner) -> bool {
    board(i) && i.session.view.pose != REST
}
fn has_trace(i: &Inner) -> bool {
    i.open && i.session.board().is_some_and(|b| b.trace.is_some())
}
const fn nothing(_: &mut Inner) {}

/// An edit of the whole document, with the board in front.
fn edit(i: &mut Inner, says: &str, change: impl FnOnce(&mut Document, &mut View, &mut Evaluator)) {
    i.still();
    i.session.edit(says, "", change);
}

fn align(i: &mut Inner, edge: Edge) {
    i.edit("Line up", "", |b, ids, e| ops::align(b, ids, edge, e));
}

fn order(i: &mut Inner, to: Order) {
    i.edit("Change the order", "", |b, ids, _| ops::order(b, ids, to));
}

fn join(i: &mut Inner, says: &str, joint: Joint) {
    edit(i, says, |d, v, e| {
        // One group only changes how it is put together.
        if let [id] = v.chosen[..] {
            let changed = d.board_mut(v.board).is_some_and(|b| {
                b.node(id).is_some_and(|n| n.shape().is_none())
                    && b.change(id, |n| {
                        if let Body::Group { joint: old, .. } = &mut n.body {
                            *old = joint;
                        }
                    })
            });
            if changed {
                return;
            }
        }
        let ids = ids_copy(&v.chosen);
        if let Some(id) = ops::group(d, v.board, &ids, joint, e) {
            v.choose(vec![id]);
        }
    });
}

fn turn(i: &mut Inner, by: f64) {
    let Some(r) = i.session.chosen_bounds() else {
        return;
    };
    let way = Affine::rotate_about(by.to_radians(), r.center());
    i.edit("Turn", "", |b, ids, e| ops::map(b, ids, way, false, e));
}

fn zoom(i: &mut Inner, by: f64) {
    let middle = (i.view.to_vec2() / 2.0).to_point();
    i.camera.zoom_at(middle, by);
}

/// Puts the board that is `by` further in front.
fn go(i: &mut Inner, by: isize) {
    let boards = &i.session.document().boards;
    let at = boards.iter().position(|b| b.id == i.session.view.board);
    let Some(at) = at else { return };
    let count = boards.len();
    // Round from the last to the first, and back.
    let to = (at + count)
        .checked_add_signed(by)
        .map_or(at, |to| to % count);
    let id = boards[to].id;
    i.bring(id);
}

fn symmetry(i: &mut Inner, around: u32, mirror: bool) {
    i.edit("Change the symmetry", "", |b, _, _| {
        b.symmetry = Symmetry { around, mirror };
    });
}

fn new_board(i: &mut Inner, icon: bool) {
    edit(i, if icon { "New icon" } else { "New board" }, |d, v, _| {
        let id = d.fresh();
        let front = d.boards.iter().position(|b| b.id == v.board);
        let like = front.map(|f| std::sync::Arc::clone(&d.boards[f]));
        let grid = d.family.grid;
        let (w, h) = if icon {
            (grid, grid)
        } else {
            like.as_ref()
                .filter(|b| !b.icon)
                .map_or((512.0, 512.0), |b| (b.width, b.height))
        };
        let count = d.boards.iter().filter(|b| b.icon == icon).count() + 1;
        let word = if icon { "icon" } else { "board" };
        let mut board = Board::new(id, format!("{word}-{count}"), w, h);
        board.icon = icon;
        if let Some(like) = &like {
            board.group.clone_from(&like.group);
        }
        d.boards.insert(
            front.map_or(d.boards.len(), |f| f + 1),
            std::sync::Arc::new(board),
        );
        *v = View {
            board: id,
            ..View::default()
        };
    });
    i.front();
}

fn delete(i: &mut Inner) {
    if knots(i) {
        i.edit_knots("Delete the points", |subs, at| {
            bend::remove(subs, at, false);
        });
        return;
    }
    i.edit("Delete", "", |b, ids, _| {
        ops::remove(b, ids);
        ops::forget(b);
        ids.clear();
    });
}

fn each(i: &mut Inner, says: &str, change: impl Fn(&mut estela_core::doc::Node)) {
    i.edit(says, "", |b, ids, _| {
        for id in ids.iter() {
            b.change(*id, &change);
        }
    });
}

fn add_effect(i: &mut Inner, key: &str) {
    crate::panel::write(i, "effect.add", key, 0);
}

fn copy_look(i: &mut Inner) {
    if let Some(n) = i.one() {
        let look = Look {
            fill: n.fill.duplicate(),
            stroke: n.stroke.as_ref().map(Stroke::duplicate),
        };
        i.copied_look = Some((look, n.opacity, n.glow));
        i.say("Its paint was copied", false);
    }
}

fn paste_look(i: &mut Inner) {
    let Some((look, opacity, glow)) = i.copied_look.take() else {
        return;
    };
    each(i, "Paste the paint", |n| {
        n.fill = look.fill.duplicate();
        n.stroke = look.stroke.as_ref().map(Stroke::duplicate);
        (n.opacity, n.glow) = (opacity, glow);
    });
    i.copied_look = Some((look, opacity, glow));
}

/// Every node with the same paint as the chosen one, or the same kind.
fn alike(i: &mut Inner, kind: bool) {
    let (Some(one), Some(board)) = (i.one(), i.session.seen()) else {
        return;
    };
    let mut found = Vec::new();
    board.walk(|n| {
        let same = if kind {
            n.shape().map(Shape::kind) == one.shape().map(Shape::kind)
        } else {
            n.fill == one.fill
                && n.stroke.as_ref().map(|s| &s.paint) == one.stroke.as_ref().map(|s| &s.paint)
        };
        if same && !n.locked && !n.hidden {
            found.push(n.id);
        }
    });
    i.session.look(|v, _| v.choose(found));
}

fn select_all(i: &mut Inner) {
    if i.session.view.bent != 0 {
        if let Some((subs, _)) = crate::sheet::tools::bent(i) {
            let all = subs
                .iter()
                .enumerate()
                .flat_map(|(s, sub)| (0..sub.knots.len()).map(move |k| (s, k)))
                .collect();
            i.session.look(|v, _| v.knots = all);
            return;
        }
    }
    let Some(board) = i.session.board() else {
        return;
    };
    let inside = board.node(i.session.view.inside);
    let list = inside.map_or(board.nodes.as_slice(), |n| n.children());
    let all: Vec<Id> = list
        .iter()
        .filter(|n| !n.hidden && !n.locked)
        .map(|n| n.id)
        .collect();
    i.session.look(|v, _| v.choose(all));
}

fn invert(i: &mut Inner) {
    let Some(board) = i.session.board() else {
        return;
    };
    let chosen = &i.session.view.chosen;
    let rest = board
        .nodes
        .iter()
        .filter(|n| !n.hidden && !n.locked && !chosen.contains(&n.id))
        .map(|n| n.id)
        .collect();
    i.session.look(|v, _| v.choose(rest));
}

fn play(i: &mut Inner) {
    if i.playing.take().is_some() {
        i.shown_at = None;
        return;
    }
    let from = i.shown_at.unwrap_or(0.0);
    let long = i.session.board().map_or(0.0, |b| b.motion.length(b));
    i.playing = Some(Playing {
        since: std::time::Instant::now(),
        from: if from >= long { 0.0 } else { from },
    });
}

/// A new pose, as the one in front is, with a step that goes to it.
fn new_pose(i: &mut Inner) {
    i.still();
    let (board, pose) = (i.session.view.board, i.session.view.pose);
    i.session.edit("New pose", "", |d, v, _| {
        let id = d.fresh();
        if let Some(b) = d.board_mut(board) {
            let nodes = b.motion.pose(pose).map(|p| {
                p.nodes
                    .iter()
                    .map(|(k, v)| (*k, std::sync::Arc::clone(v)))
                    .collect()
            });
            let name = format!("Pose {}", b.motion.poses.len() + 1);
            b.motion.poses.push(Pose {
                id,
                name,
                nodes: nodes.unwrap_or_default(),
            });
            if b.motion.steps.is_empty() {
                b.motion.steps.push(Step::to(REST));
            }
            b.motion.steps.push(Step::to(id));
            v.pose = id;
        }
    });
}

fn delete_pose(i: &mut Inner) {
    let pose = i.session.view.pose;
    edit(i, "Delete the pose", |d, v, _| {
        // The drawing itself is what is changed, and not how the pose has it.
        v.pose = REST;
        if let Some(b) = d.board_mut(v.board) {
            b.motion.poses.retain(|p| p.id != pose);
            b.motion.steps.retain(|s| s.pose != pose);
            if b.motion.steps.len() < 2 {
                b.motion.steps.clear();
            }
        }
    });
}

/// What the pose has of what is chosen goes, so that it is as the drawing has it.
fn forget_pose(i: &mut Inner) {
    let (pose, ids) = (i.session.view.pose, ids_copy(&i.session.view.chosen));
    let board = i.session.view.board;
    let rest = |v: &mut View| v.pose = REST;
    i.still();
    // With the drawing in front the poses are changed as they are kept.
    i.session.look(|v, _| rest(v));
    i.session.edit("Back as drawn", "", |d, _, _| {
        if let Some(b) = d.board_mut(board) {
            let mut under = Vec::new();
            for id in &ids {
                if let Some(n) = b.node(*id) {
                    n.walk(&mut |c| under.push(c.id));
                }
            }
            if let Some(p) = b.motion.poses.iter_mut().find(|p| p.id == pose) {
                p.nodes.retain(|id, _| !under.contains(id));
            }
        }
    });
    i.session.look(|v, _| {
        v.pose = pose;
        v.chosen.clone_from(&ids);
    });
}

/// Colours what is chosen with the colours of the document, one after the other.
fn spread_colors(i: &mut Inner) {
    let names: Vec<_> = i
        .session
        .document()
        .palette
        .iter()
        .filter(|s| s.name != "ink" && s.name != "ground")
        .map(|s| text(&s.name))
        .collect();
    if names.is_empty() {
        return;
    }
    i.edit("Spread the colours", "", |b, ids, _| {
        for (n, id) in ids.iter().enumerate() {
            let ink = Ink::Named(names[n % names.len()].as_str().into(), 255);
            b.change(*id, |node| {
                if let (Some(s), false) = (&mut node.stroke, node.fill.is_some()) {
                    s.paint = Paint::Flat(ink);
                } else {
                    node.fill = Paint::Flat(ink);
                }
            });
        }
    });
}

/// Swaps the fill and the line.
fn swap(i: &mut Inner) {
    let width = i.line_width();
    each(i, "Swap the fill and the line", |n| {
        let line = n.stroke.take();
        let fill = std::mem::replace(
            &mut n.fill,
            line.as_ref().map_or(Paint::None, |s| s.paint.duplicate()),
        );
        if fill.is_some() {
            let mut s = line.unwrap_or_else(|| {
                estela_core::paint::Stroke::new(Ink::Named("ink".into(), 255), width)
            });
            s.paint = fill;
            n.stroke = Some(s);
        }
    });
}

/// Makes the board as large as what is on it.
fn hug(i: &mut Inner) {
    i.edit("Fit the board to the drawing", "", |b, _, e| {
        let ids: Vec<Id> = b.nodes.iter().map(|n| n.id).collect();
        let Some(r) = ops::bounds(b, &ids, e) else {
            return;
        };
        ops::shift(b, &ids, -r.origin().to_vec2(), e);
        b.width = r.width().ceil().max(1.0);
        b.height = r.height().ceil().max(1.0);
    });
    i.front();
}

fn offset_copy(i: &mut Inner) {
    let far = if icon(i) { 1.0 } else { 16.0 };
    edit(i, "Duplicate", |d, v, e| {
        let ids = ids_copy(&v.chosen);
        let made = ops::duplicate(d, v.board, &ids, Vec2::new(far, far), e);
        v.choose(made);
    });
}

fn duplicate_board(i: &mut Inner) {
    edit(i, "Duplicate the board", |d, v, _| {
        let Some(at) = d.boards.iter().position(|b| b.id == v.board) else {
            return;
        };
        let id = d.fresh();
        let mut board = Board::clone(&d.boards[at]);
        board.id = id;
        board.name = format!("{} copy", board.name);
        let mut was = std::collections::BTreeMap::new();
        for node in &mut board.nodes {
            d.renumber(node, &mut was);
        }
        for pose in &mut board.motion.poses {
            let nodes = std::mem::take(&mut pose.nodes);
            pose.nodes = nodes
                .into_iter()
                .filter_map(|(id, mut n)| {
                    let new = *was.get(&id)?;
                    std::sync::Arc::make_mut(&mut n).id = new;
                    Some((new, n))
                })
                .collect();
        }
        d.boards.insert(at + 1, std::sync::Arc::new(board));
        *v = View {
            board: id,
            ..View::default()
        };
    });
    i.front();
}

fn delete_board(i: &mut Inner) {
    edit(i, "Delete the board", |d, v, _| {
        let Some(at) = d.boards.iter().position(|b| b.id == v.board) else {
            return;
        };
        if d.boards.len() < 2 {
            return;
        }
        d.boards.remove(at);
        *v = View {
            board: d.boards[at.min(d.boards.len() - 1)].id,
            ..View::default()
        };
    });
    i.front();
}

fn show_chosen(i: &mut Inner) {
    let Some(r) = i.session.chosen_bounds() else {
        i.camera.fitted = true;
        i.fit();
        return;
    };
    let r = if r.area() > 0.0 {
        r
    } else {
        r.inflate(1.0, 1.0)
    };
    let view = i.view;
    i.camera.show(r, view, 90.0);
    i.camera.fitted = false;
}

fn weight(i: &mut Inner, by: f64) {
    i.looks.weight = (i.looks.weight + by).clamp(200.0, 700.0);
}

/// Puts what is chosen in the middle of the board, and as large as an icon is.
fn fit_icon(i: &mut Inner) {
    i.edit("Fit to the icon", "", |b, ids, e| {
        let Some(r) = ops::bounds(b, ids, e) else {
            return;
        };
        let k = b.width * (20.0 / 24.0) / r.width().max(r.height()).max(1e-6);
        let to = b.center();
        let way = Affine::translate(to.to_vec2())
            * Affine::scale(k)
            * Affine::translate(-r.center().to_vec2());
        ops::map(b, ids, way, false, e);
    });
}

/// How far a point may be from where it was when a line is made simpler.
fn slack(i: &Inner) -> f64 {
    let side = i.session.board().map_or(512.0, |b| b.width.max(b.height));
    side / 400.0
}

macro_rules! commands {
    ($($group:literal { $($id:literal $name:literal $icon:literal $keys:literal $can:expr => $run:expr;)* })*) => {
        /// Every one there is, in the order they are listed.
        pub static COMMANDS: &[Command] = &[
            $($(Command {
                id: $id,
                name: $name,
                icon: $icon,
                keys: $keys,
                group: $group,
                can: $can,
                run: $run,
            },)*)*
        ];
    };
}

commands! {
    "Tools" {
        "tool.select" "Select" "cursor" "v" board => |i| i.take(Tool::Select);
        "tool.bend" "Edit points" "bend" "a" board => |i| i.take(Tool::Bend);
        "tool.pen" "Pen" "nib" "p" board => |i| i.take(Tool::Pen);
        "tool.pencil" "Pencil" "edit" "b" board => |i| i.take(Tool::Pencil);
        "tool.line" "Line" "line" "l" board => |i| i.take(Tool::Line);
        "tool.rect" "Rectangle" "rect" "r" board => |i| i.take(Tool::Rect);
        "tool.ellipse" "Ellipse" "ellipse" "o" board => |i| i.take(Tool::Ellipse);
        "tool.ngon" "Polygon" "ngon" "n" board => |i| i.take(Tool::Ngon);
        "tool.star" "Star" "star" "s" board => |i| i.take(Tool::Star);
        "tool.lobes" "Lobes" "lobes" "w" board => |i| i.take(Tool::Lobes);
        "tool.drop" "Drop" "droplet" "d" board => |i| i.take(Tool::Drop);
        "tool.text" "Text" "text" "t" board => |i| i.take(Tool::Text);
        "tool.pick" "Pick a paint" "pick" "i" board => |i| i.take(Tool::Pick);
        "tool.hand" "Move the sheet" "move" "h" board => |i| i.take(Tool::Hand);
    }
    "Edit" {
        "undo" "Undo" "undo" "mod+z" |i| i.session.can_undo().is_some() && i.open => |i| {
            i.still();
            i.pen = 0;
            i.session.undo();
        };
        "redo" "Redo" "redo" "mod+shift+z" |i| i.session.can_redo().is_some() && i.open => |i| {
            i.still();
            i.session.redo();
        };
        "window.cut" "Cut" "" "mod+x" some => nothing;
        "window.copy" "Copy" "copy" "mod+c" some => nothing;
        "window.paste" "Paste" "paste" "mod+v" board => nothing;
        "duplicate" "Duplicate" "duplicate" "mod+d" some => offset_copy;
        "delete" "Delete" "delete" "backspace" thing => delete;
        "delete.too" "Delete" "" "delete" thing => delete;
        "window.rename" "Rename" "" "mod+r" some => nothing;
        "copy.look" "Copy its paint" "palette" "mod+alt+c" |i| i.one().is_some() => copy_look;
        "paste.look" "Paste the paint" "" "mod+alt+v" |i| some(i) && i.copied_look.is_some() => paste_look;
        "window.copy.svg" "Copy as SVG" "" "mod+shift+c" board => nothing;
        "window.copy.byld" "Copy as byld" "code" "" board => nothing;
        "swap" "Swap the fill and the line" "" "shift+x" some => swap;
        "colors.spread" "Spread the colours" "" "" several => spread_colors;
    }
    "Select" {
        "select.all" "Select all" "" "mod+a" board => select_all;
        "select.none" "Let go" "" "escape" open => |i| {
            if i.menu.take().is_none() {
                i.escape();
            }
        };
        "select.rest" "Select the rest" "" "mod+shift+a" board => invert;
        "select.paint" "Select what has its paint" "" "" |i| i.one().is_some() => |i| alike(i, false);
        "select.kind" "Select what is of its kind" "" "" |i| i.one().is_some() => |i| alike(i, true);
    }
    "Arrange" {
        "order.front" "Bring to the front" "to-front" "]" some => |i| order(i, Order::Front);
        "order.forward" "Bring forward" "" "mod+]" some => |i| order(i, Order::Forward);
        "order.backward" "Send backward" "" "mod+[" some => |i| order(i, Order::Backward);
        "order.back" "Send to the back" "to-back" "[" some => |i| order(i, Order::Back);
        "align.left" "Line up at the left" "align-left" "alt+a" some => |i| align(i, Edge::Left);
        "align.center" "Line up at the centre" "align-center" "alt+h" some => |i| align(i, Edge::Center);
        "align.right" "Line up at the right" "align-right" "alt+d" some => |i| align(i, Edge::Right);
        "align.top" "Line up at the top" "align-top" "alt+w" some => |i| align(i, Edge::Top);
        "align.middle" "Line up at the middle" "align-middle" "alt+v" some => |i| align(i, Edge::Middle);
        "align.bottom" "Line up at the bottom" "align-bottom" "alt+s" some => |i| align(i, Edge::Bottom);
        "space.across" "Same space across" "space-across" "alt+shift+h" three => |i| {
            i.edit("Space out", "", |b, ids, e| ops::distribute(b, ids, false, None, e));
        };
        "space.down" "Same space down" "space-down" "alt+shift+v" three => |i| {
            i.edit("Space out", "", |b, ids, e| ops::distribute(b, ids, true, None, e));
        };
        "flip.across" "Flip across" "flip-across" "shift+h" some => |i| {
            i.edit("Flip", "", |b, ids, e| ops::flip(b, ids, false, e));
        };
        "flip.down" "Flip down" "flip-down" "shift+v" some => |i| {
            i.edit("Flip", "", |b, ids, e| ops::flip(b, ids, true, e));
        };
        "turn.right" "Turn a quarter right" "" "alt+." some => |i| turn(i, 90.0);
        "turn.left" "Turn a quarter left" "" "alt+," some => |i| turn(i, -90.0);
        "group" "Group" "folder" "mod+g" some => |i| join(i, "Group", Joint::None);
        "ungroup" "Ungroup" "" "mod+shift+g" grouped => |i| {
            i.edit("Ungroup", "", |b, ids, e| *ids = ops::ungroup(b, ids, e));
        };
        "hide" "Hide or show" "eye-off" "mod+shift+h" some => |i| {
            let all = i.session.board().is_some_and(|b| {
                i.session.view.chosen.iter().all(|id| b.node(*id).is_some_and(|n| n.hidden))
            });
            each(i, if all { "Show" } else { "Hide" }, |n| n.hidden = !all);
        };
        "lock" "Lock" "lock" "mod+shift+l" some => |i| {
            each(i, "Lock", |n| n.locked = true);
            i.session.look(|v, _| v.choose(Vec::new()));
        };
        "show.all" "Show everything" "eye" "" board => |i| {
            i.edit("Show everything", "", |b, _, _| {
                let mut ids = Vec::new();
                b.walk(|n| if n.hidden { ids.push(n.id) });
                for id in ids { b.change(id, |n| n.hidden = false); }
            });
        };
        "unlock.all" "Unlock everything" "unlock" "" board => |i| {
            i.edit("Unlock everything", "", |b, _, _| {
                let mut ids = Vec::new();
                b.walk(|n| if n.locked { ids.push(n.id) });
                for id in ids { b.change(id, |n| n.locked = false); }
            });
        };
    }
    "Combine" {
        "join.union" "Union" "union" "mod+alt+u" |i| several(i) || grouped(i) => |i| join(i, "Union", Joint::Union);
        "join.subtract" "Subtract" "subtract" "mod+alt+s" |i| several(i) || grouped(i) => |i| join(i, "Subtract", Joint::Subtract);
        "join.intersect" "Intersect" "intersect" "mod+alt+i" |i| several(i) || grouped(i) => |i| join(i, "Intersect", Joint::Intersect);
        "join.exclude" "Exclude" "exclude" "mod+alt+x" |i| several(i) || grouped(i) => |i| join(i, "Exclude", Joint::Exclude);
        "join.melt" "Melt together" "drops" "mod+alt+m" |i| several(i) || grouped(i) => |i| {
            let radius = if icon(i) { 1.0 } else { 16.0 };
            join(i, "Melt together", Joint::Melt(radius));
        };
        "join.blend" "Blend from one to the other" "steps" "mod+alt+b" |i| several(i) || grouped(i) => |i| join(i, "Blend", Joint::Blend(6));
        "join.mask" "Use the bottom one as a mask" "mask" "mod+alt+k" |i| several(i) || grouped(i) => |i| join(i, "Mask", Joint::Mask);
        "flatten" "Flatten to one path" "" "mod+e" some => |i| edit(i, "Flatten", |d, v, e| {
            let ids = ids_copy(&v.chosen);
            ops::flatten(d, v.board, &ids, e);
        });
        "outline" "Make the line a shape" "" "mod+shift+o" some => |i| edit(i, "Outline the line", |d, v, e| {
            let ids = ids_copy(&v.chosen);
            ops::outline(d, v.board, &ids, e);
        });
    }
    "Path" {
        "path.make" "Make it a path" "path" "" some => |i| {
            i.edit("Make it a path", "", |b, ids, e| ops::to_path(b, ids, e));
        };
        "path.simplify" "Make it simpler" "" "mod+alt+l" some => |i| {
            let slack = slack(i);
            i.edit("Make it simpler", "", |b, ids, _| ops::simplify(b, ids, slack));
        };
        "path.join" "Join the lines" "" "mod+j" some => |i| {
            i.edit("Join the lines", "", |b, ids, e| {
                if let Some(id) = ops::join(b, ids, e) { *ids = vec![id]; }
            });
        };
        "path.split" "Split into its parts" "" "" some => |i| edit(i, "Split", |d, v, _| {
            let ids = ids_copy(&v.chosen);
            let made = ops::split(d, v.board, &ids);
            v.choose(made);
        });
        "knot.corner" "Corner points" "" "" knots => |i| i.tie_knots(Tie::Corner);
        "knot.smooth" "Smooth points" "" "" knots => |i| i.tie_knots(Tie::Smooth);
        "knot.cut" "Cut the path here" "" "" knots => |i| {
            i.edit_knots("Cut the path", |subs, at| {
                if let Some(at) = at.first() { bend::open(subs, *at); }
            });
        };
        "knot.gap" "Delete and leave a gap" "" "shift+backspace" knots => |i| {
            i.edit_knots("Delete the points", |subs, at| bend::remove(subs, at, true));
        };
        "path.reverse" "Turn its direction round" "" "" |i| i.one().is_some() => |i| {
            each(i, "Turn the path round", |n| {
                if let Body::Shape(Shape::Path { subs, .. }) = &mut n.body {
                    for s in subs { s.reverse(); }
                }
            });
        };
    }
    "Effects" {
        "effect.around" "Repeat around the middle" "around" "" some => |i| add_effect(i, "around");
        "effect.mirror" "Mirror" "mirror" "" some => |i| add_effect(i, "mirror");
        "effect.grid" "Repeat in a grid" "" "" some => |i| add_effect(i, "grid");
        "effect.trail" "Leave a trail" "" "" some => |i| add_effect(i, "trail");
        "effect.melt" "Melt its corners" "" "" some => |i| add_effect(i, "melt");
        "effect.round" "Round its corners" "" "" some => |i| add_effect(i, "round");
        "effect.grow" "Grow or shrink its outline" "" "" some => |i| add_effect(i, "grow");
        "effect.trim" "Trim the line" "" "" some => |i| add_effect(i, "trim");
        "effect.taper" "Taper the line" "" "" some => |i| add_effect(i, "taper");
        "effect.wobble" "Draw it as a hand would" "" "" some => |i| add_effect(i, "wobble");
        "effect.wave" "Make waves" "" "" some => |i| add_effect(i, "wave");
        "effect.twist" "Twist" "" "" some => |i| add_effect(i, "twist");
        "effect.bake" "Keep the effects as shapes" "" "" some => |i| edit(i, "Keep the effects", |d, v, e| {
            let ids = ids_copy(&v.chosen);
            ops::flatten(d, v.board, &ids, e);
        });
        "symmetry.none" "Draw with no symmetry" "" "" board => |i| symmetry(i, 1, false);
        "symmetry.mirror" "Draw mirrored" "mirror" "" board => |i| symmetry(i, 1, true);
        "symmetry.three" "Draw three times round" "" "" board => |i| symmetry(i, 3, false);
        "symmetry.six" "Draw a flake of six" "" "" board => |i| symmetry(i, 6, true);
        "symmetry.eight" "Draw a mandala of eight" "" "" board => |i| symmetry(i, 8, true);
    }
    "Icon" {
        "icon.drop" "Make it the drop" "droplet" "" |i| icon(i) && some(i) => |i| each(i, "Make it the drop", |n| {
            n.role = if n.role == Role::Drop { Role::Line } else { Role::Drop };
        });
        "icon.fit" "Fit it to the icon" "fit" "" |i| icon(i) && some(i) => fit_icon;
        "icon.lighter" "Lighter" "" "alt+-" icon => |i| weight(i, -100.0);
        "icon.heavier" "Heavier" "" "alt+=" icon => |i| weight(i, 100.0);
        "icon.lit" "Light the drop" "" "" icon => |i| i.looks.lit = !i.looks.lit;
    }
    "Motion" {
        "play" "Play or stop" "play" "mod+enter" moves => play;
        "pose.new" "New pose" "plus" "mod+alt+n" board => new_pose;
        "pose.forget" "Back as it was drawn" "" "" |i| has_pose(i) && some(i) => forget_pose;
        "pose.delete" "Delete the pose" "" "" has_pose => delete_pose;
        "pose.rest" "Go to the drawing" "" "" has_pose => |i| i.pose(REST);
    }
    "View" {
        "zoom.in" "Closer" "zoom-in" "mod+=" board => |i| zoom(i, 1.5);
        "zoom.out" "Further" "zoom-out" "mod+-" board => |i| zoom(i, 1.0 / 1.5);
        "zoom.whole" "At its size" "" "mod+0" board => |i| {
            let by = 1.0 / i.camera.zoom;
            zoom(i, by);
        };
        "zoom.fit" "Show all of it" "fit" "shift+1" board => |i| {
            i.camera.fitted = true;
            i.fit();
        };
        "zoom.chosen" "Show what is chosen" "" "shift+2" board => show_chosen;
        "view.grid" "Grid" "grid" "mod+'" board => |i| i.looks.grid = !i.looks.grid;
        "view.snap" "Settle on what is near" "magnet" "mod+shift+'" board => |i| i.looks.snap = !i.looks.snap;
        "view.wires" "Only the lines" "" "mod+y" board => |i| i.looks.wires = !i.looks.wires;
        "view.dark" "Dark or light ground" "contrast" "shift+d" board => |i| i.looks.dark = !i.looks.dark;
        "window.layers" "Layers and boards" "panel-left" "mod+1" open => nothing;
        "window.attributes" "Attributes" "panel-right" "mod+2" open => nothing;
        "window.motion" "Motion" "panel-bottom" "mod+3" open => nothing;
        "window.code" "Code" "code" "mod+4" open => nothing;
        "window.calm" "Only the drawing" "" "mod+\\" open => nothing;
    }
    "Board" {
        "board.new" "New board" "plus" "mod+shift+n" open => |i| new_board(i, false);
        "icon.new" "New icon" "design" "mod+shift+i" open => |i| new_board(i, true);
        "board.duplicate" "Duplicate the board" "" "" board => duplicate_board;
        "board.delete" "Delete the board" "" "" boards => delete_board;
        "board.next" "Next board" "" "pagedown" boards => |i| go(i, 1);
        "board.previous" "Previous board" "" "pageup" boards => |i| go(i, -1);
        "board.hug" "Fit the board to the drawing" "" "" |i| board(i) && !icon(i) => hug;
        "trace.toggle" "Show or hide the picture to trace" "eye-off" "" has_trace => |i| {
            let hidden = i.session.board().and_then(|b| b.trace.as_ref()).is_some_and(|t| t.hidden);
            i.edit(if hidden { "Show the picture" } else { "Hide the picture" }, "", |b, _, _| {
                if let Some(t) = &mut b.trace {
                    t.hidden = !hidden;
                }
            });
        };
        "trace.lock" "Lock or unlock the picture to trace" "lock" "" has_trace => |i| {
            let locked = i.session.board().and_then(|b| b.trace.as_ref()).is_some_and(|t| t.locked);
            i.edit(if locked { "Unlock the picture" } else { "Lock the picture" }, "", |b, _, _| {
                if let Some(t) = &mut b.trace {
                    t.locked = !locked;
                }
            });
        };
        "trace.remove" "Take away the picture to trace" "delete" "" has_trace => |i| {
            i.edit("Take the picture away", "", |b, _, _| {
                b.trace = None;
            });
        };
    }
    "File" {
        "window.new" "New" "file" "mod+n" always => nothing;
        "window.open" "Open" "folder" "mod+o" always => nothing;
        "window.save" "Save" "save" "mod+s" open => nothing;
        "window.save.as" "Save as" "" "mod+shift+s" open => nothing;
        "window.import" "Place an SVG" "download" "" board => nothing;
        "window.trace.open" "Trace a picture" "image" "" board => nothing;
        "window.export" "Export" "share" "mod+shift+e" open => nothing;
        "window.close" "Close" "" "mod+w" open => nothing;
        "window.actions" "Quick actions" "search" "mod+k" open => nothing;
    }
}

/// The one called `id`.
#[must_use]
pub fn named(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.id == id)
}

/// The keys as this computer writes them.
#[must_use]
pub fn shown(keys: &str, apple: bool) -> String {
    let mut out = String::new();
    let parts: Vec<&str> = if keys == "+" {
        vec!["+"]
    } else {
        keys.split('+').collect()
    };
    for (i, part) in parts.iter().enumerate() {
        let sign = match (*part, apple) {
            ("mod", true) => "⌘",
            ("mod", false) => "Ctrl",
            ("shift", true) => "⇧",
            ("shift", false) => "Shift",
            ("alt", true) => "⌥",
            ("alt", false) => "Alt",
            ("enter", _) => "Enter",
            ("escape", _) => "Esc",
            ("backspace", true) => "⌫",
            ("backspace", false) => "Backspace",
            ("delete", _) => "Del",
            ("pagedown", _) => "Page Down",
            ("pageup", _) => "Page Up",
            (key, _) => {
                if i > 0 && !apple {
                    out.push('+');
                }
                out.push_str(&key.to_uppercase());
                continue;
            }
        };
        if i > 0 && !apple {
            out.push('+');
        }
        out.push_str(sign);
    }
    out
}

/// Every one as it is now.
#[must_use]
pub fn rows(inner: &Inner, apple: bool) -> Vec<CommandRow> {
    COMMANDS
        .iter()
        .map(|c| CommandRow {
            id: c.id.into(),
            name: c.name.into(),
            icon: c.icon.into(),
            keys: c.keys.into(),
            shown: shown(c.keys, apple),
            group: c.group.into(),
            can: (c.can)(inner),
        })
        .collect()
}

impl Inner {
    /// Puts board `id` in front.
    pub fn bring(&mut self, id: Id) {
        if self.pen != 0 {
            self.end_pen();
        }
        self.session.look(|v, _| {
            *v = View {
                board: id,
                ..View::default()
            };
        });
        self.tool = Tool::Select;
        self.front();
    }

    /// Puts a pose in front, or the drawing itself.
    pub fn pose(&mut self, id: Id) {
        self.still();
        self.session.look(|v, _| v.pose = id);
    }

    /// Does `id`. Says whether there is such a thing and it could be done.
    pub fn run(&mut self, id: &str) -> bool {
        let Some(command) = named(id) else {
            return false;
        };
        if !(command.can)(self) {
            return false;
        }
        (command.run)(self);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{COMMANDS, shown};
    use std::collections::BTreeSet;

    #[test]
    fn each_has_a_word_and_keys_of_its_own() {
        let ids: BTreeSet<_> = COMMANDS.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), COMMANDS.len());
        let keys: Vec<_> = COMMANDS
            .iter()
            .map(|c| c.keys)
            .filter(|k| !k.is_empty())
            .collect();
        let own: BTreeSet<_> = keys.iter().copied().collect();
        let twice: Vec<_> = own
            .iter()
            .filter(|k| keys.iter().filter(|o| o == k).count() > 1)
            .collect();
        assert!(twice.is_empty(), "{twice:?}");
    }

    #[test]
    fn keys_are_written_as_the_computer_does() {
        assert_eq!(shown("mod+shift+z", true), "⌘⇧Z");
        assert_eq!(shown("mod+shift+z", false), "Ctrl+Shift+Z");
        assert_eq!(shown("v", false), "V");
        assert_eq!(shown("", true), "");
    }
}
