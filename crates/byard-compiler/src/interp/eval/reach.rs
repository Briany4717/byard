//! Reaching what a `ScrollView` has scrolled out of sight.
//!
//! A child that is entirely clipped is not painted (RFC-0005), and what is not
//! painted registers nothing: no focus stop, no handler, no node in the
//! accessibility tree. So the walk paints some of them all the same, where the
//! clip hides every pixel:
//!
//! - for the keyboard, the nearest clipped children that can take focus on each
//!   side of what is in view and of the child that has focus, and the ones at
//!   both ends of the list. Tab then always has a next stop, and wraps; moving
//!   there scrolls it into view, which brings the one after it within reach.
//!   A long list still costs little more than what it shows.
//! - with an accessibility tree wanted, all of them: a reader moves through
//!   content, not through pixels (RFC-0042).

use super::animation::AnimSlot;
use super::layout::{Concrete, Pools};
use super::{Interpreter, RenderNode};
use crate::interp::intrinsics::Rect;
use crate::parser::ast::{Attr, AttrKind};
use byard_core::atlas::layout::AtlasNodeId;
use byard_core::frame::Transform;

/// How many clipped children that can take focus are painted next to each
/// place focus can move from. Two, so that two presses of Tab between one frame
/// and the next still land in order.
const MARGIN: usize = 2;

/// Where an element drawn inside a scroll view was, for the view to be moved
/// to show it.
#[derive(Clone, Copy)]
pub(super) struct Placed {
    /// The element.
    pub(super) elem: u32,
    /// Where it was drawn, scrolled, in viewport space.
    pub(super) rect: Rect,
    /// The innermost scroll view that can move it, among the frame's targets.
    pub(super) view: usize,
}

/// One child of a list the walk is about to paint.
struct Row<'a> {
    child: Concrete<'a>,
    /// Where its subtree starts among the frame's layout nodes.
    start: usize,
    /// Whether the scroll has put all of it out of sight.
    clipped: bool,
}

/// What painting a clipped subtree would make reachable.
#[derive(Clone, Copy, Default)]
struct Probe {
    /// Something in it can take focus.
    focusable: bool,
    /// Something in it asks for focus: it has to be painted to be given it.
    asks: bool,
}

impl Interpreter {
    /// Which of `children`, the first of whose layout nodes is
    /// `flat_ids[start]`, the walk leaves out under `clip`: those it has put
    /// out of sight, less the ones that stay reachable. Empty when none is left
    /// out.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn left_out<'a>(
        &mut self,
        children: impl Iterator<Item = Concrete<'a>>,
        start: usize,
        flat_ids: &[AtlasNodeId],
        transform: Transform,
        clip: Option<byard_core::frame::Rect>,
        pools: Pools<'_>,
    ) -> Vec<bool> {
        // RFC-0042: a reader moves through content, not through pixels.
        let Some(clip) = clip.filter(|_| !self.access.on) else {
            return Vec::new();
        };
        let slot = self.anim_slot;
        let mut at = start;
        let rows: Vec<Row<'_>> = children
            .map(|child| {
                self.anim_slot = child.slot;
                let start = at;
                at += self.flat_len(child.node, pools);
                // Where it is drawn, not only where it was laid out: its own
                // `translate` can bring it into view from a slot that is off
                // screen.
                let clipped = flat_ids.get(start).is_some_and(|&id| {
                    let drawn = self.child_drawn_transform(child.node, id, transform);
                    self.child_fully_clipped(id, drawn, clip)
                });
                Row {
                    child,
                    start,
                    clipped,
                }
            })
            .collect();
        self.anim_slot = slot;
        if !rows.iter().any(|r| r.clipped) {
            return Vec::new();
        }
        let reachable = self.reachable_rows(&rows, flat_ids, pools);
        rows.iter()
            .zip(reachable)
            .map(|(row, reachable)| row.clipped && !reachable)
            .collect()
    }

    /// Which of the clipped `rows` are painted all the same, for the keyboard.
    fn reachable_rows(
        &mut self,
        rows: &[Row<'_>],
        flat_ids: &[AtlasNodeId],
        pools: Pools<'_>,
    ) -> Vec<bool> {
        let mut paint = vec![false; rows.len()];
        let probes: Vec<Probe> = rows
            .iter()
            .map(|r| {
                if r.clipped {
                    self.probe(r.child.node, r.child.slot, pools)
                } else {
                    Probe::default()
                }
            })
            .collect();
        let focused = self.router.focused();
        let holder = focused.and_then(|elem| {
            rows.iter().position(|r| {
                let end = r.start + self.flat_len(r.child.node, pools);
                flat_ids.get(r.start..end).is_some_and(|ids| {
                    ids.iter()
                        .any(|&id| self.atlas.node_index(id) == Some(elem))
                })
            })
        });

        let mut take = |range: &mut dyn Iterator<Item = usize>| {
            for i in range.filter(|&i| probes[i].focusable).take(MARGIN) {
                paint[i] = true;
            }
        };
        let n = rows.len();
        take(&mut (0..n));
        take(&mut (0..n).rev());
        if let Some(first) = rows.iter().position(|r| !r.clipped) {
            take(&mut (0..first).rev());
        }
        if let Some(last) = rows.iter().rposition(|r| !r.clipped) {
            take(&mut (last + 1..n));
        }
        if let Some(held) = holder {
            take(&mut (0..held).rev());
            take(&mut (held + 1..n));
            paint[held] = true;
        }
        for (paint, probe) in paint.iter_mut().zip(&probes) {
            *paint |= probe.asks;
        }
        paint
    }

    /// Looks through the subtree at `node`, expanded under `slot`, for anything
    /// that can take focus or asks for it.
    fn probe(&mut self, node: &RenderNode, slot: AnimSlot, pools: Pools<'_>) -> Probe {
        match node {
            RenderNode::Box {
                name,
                attrs,
                env_snapshot,
                children,
                action,
                ..
            } => {
                let mut found = Probe {
                    focusable: Self::can_take_focus(name.as_str(), attrs, action.is_some()),
                    asks: false,
                };
                // Most do not ask, and reading whether one does needs the
                // names it was written among.
                let may_ask = attrs
                    .iter()
                    .any(|a| matches!(a.name.as_str(), "autofocus" | "focused"));
                if may_ask {
                    let env_base = self.env.len();
                    for (k, v) in env_snapshot {
                        self.env.push(k.clone(), v.clone());
                    }
                    // A bound `focused:` that is true, or an `autofocus`.
                    found.asks = self.eval_bool_prop(attrs, "autofocus") == Some(true)
                        || self
                            .resolve_focused_sig(attrs)
                            .is_some_and(|s| self.ctx.peek_signal(s).as_bool() == Some(true));
                    self.env.truncate(env_base);
                }
                for child in self.expand_concrete_in(children, pools, slot) {
                    let inner = self.probe(child.node, child.slot, pools);
                    found.focusable |= inner.focusable;
                    found.asks |= inner.asks;
                }
                found
            }
            // Its screens are not worth looking through: it is painted whenever
            // it is near.
            RenderNode::Nav { .. } => Probe {
                focusable: true,
                asks: false,
            },
            _ => Probe::default(),
        }
    }

    /// Whether the element `name` with `attrs` may register as a focus stop.
    fn can_take_focus(name: &str, attrs: &[Attr], acts: bool) -> bool {
        let event = |wanted: &[&str]| {
            attrs.iter().any(|a| {
                matches!(a.kind, AttrKind::Event { .. }) && wanted.contains(&a.name.as_str())
            })
        };
        let prop = |wanted: &str| attrs.iter().any(|a| a.name.as_str() == wanted);
        matches!(
            name,
            "TextField" | "Checkbox" | "RadioButton" | "Toggle" | "Slider"
        ) || event(&["focus", "blur"])
            || prop("focused")
            || prop("autofocus")
            || ((name == "Button" || prop("a11y_role")) && (acts || event(&["tap", "click"])))
    }

    /// Scrolls the views around `elem` until it shows, as far as they can.
    /// Returns whether any of it was out of sight, as the last frame drew it.
    pub(super) fn reveal(&mut self, elem: u32) -> bool {
        let Some(placed) = self.placed.iter().rev().find(|p| p.elem == elem).copied() else {
            return false;
        };
        let mut rect = placed.rect;
        let mut next = Some(placed.view);
        let mut hidden = false;
        while let Some(target) = next.and_then(|i| self.scroll_targets.get(i)).copied() {
            let view = target.view;
            // How far a node pokes out past each edge: a positive nudge shows
            // earlier content, so a node below the view is a negative one.
            let shift = |lo: f32, hi: f32, view_lo: f32, view_hi: f32| {
                if lo < view_lo || hi - lo > view_hi - view_lo {
                    view_lo - lo
                } else if hi > view_hi {
                    view_hi - hi
                } else {
                    0.0
                }
            };
            if let Some(axis) = target.x {
                // What it has scrolled since it was drawn moved the node too.
                rect.x += target.drawn_at.0 - self.peek_scroll(axis.sig);
                let by = shift(rect.x, rect.x + rect.w, view.x, view.x + view.w);
                if by != 0.0 {
                    let before = self.peek_scroll(axis.sig);
                    self.nudge_scroll(axis, by);
                    rect.x += before - self.peek_scroll(axis.sig);
                    hidden = true;
                }
            }
            if let Some(axis) = target.y {
                rect.y += target.drawn_at.1 - self.peek_scroll(axis.sig);
                let by = shift(rect.y, rect.y + rect.h, view.y, view.y + view.h);
                if by != 0.0 {
                    let before = self.peek_scroll(axis.sig);
                    self.nudge_scroll(axis, by);
                    rect.y += before - self.peek_scroll(axis.sig);
                    hidden = true;
                }
            }
            if let Some(elem) = target.elem {
                self.snap_anims.remove(&elem);
            }
            // What the views around it have to show is what this one does.
            let x = rect.x.max(view.x);
            let y = rect.y.max(view.y);
            rect = Rect::new(
                x,
                y,
                ((rect.x + rect.w).min(view.x + view.w) - x).max(0.0),
                ((rect.y + rect.h).min(view.y + view.h) - y).max(0.0),
            );
            next = target.parent;
        }
        hidden
    }

    /// [`reveal`](Self::reveal)s where focus has just gone, when it got there
    /// some way that shows it: a key, a program, an assistive technology.
    pub(super) fn reveal_focus(&mut self, was: Option<u32>) {
        let now = self.router.focused();
        if now != was && self.router.focus_visible() {
            if let Some(elem) = now {
                self.reveal(elem);
            }
        }
    }
}
