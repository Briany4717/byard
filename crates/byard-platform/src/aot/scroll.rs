//! What goes past the edge of an element and is scrolled to: by a wheel, by a
//! drag, and by what brings an element into view.

use byard_core::access::AccessId;
use byard_core::controls::TAP_SLOP;
use byard_core::controls::scroll::{
    OFFSET_SLACK, WHEEL_LINE_PX, can_scroll, into_view, offset_limit, scrolled,
};
use byard_core::frame::Rect;
use byard_core::{EventKind, InputEvent, InputPayload, PointerId};
use rustc_hash::FxHashMap;

use super::area::{Event, Target};
use super::touch::{Item, Use};
use super::{Input, Runtime, View};

/// Where an element is along one axis, and what moves it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Along {
    /// It is where it starts, and nothing moves it.
    #[default]
    Still,
    /// The host keeps where the person left it.
    Own,
    /// The view says where it is, and nothing else moves it.
    At(f32),
    /// The view keeps where it is, in this control.
    Kept(f32, usize),
}

/// Where a scroll settles once it stops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Snap {
    /// Free scrolling: never snaps.
    #[default]
    None,
    /// Settle to the nearest viewport-sized page.
    Page,
    /// Settle to the nearest child boundary.
    Item,
}

/// How an element scrolls what is in it, given right before it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    /// The element, from one visit to the next.
    pub id: usize,
    /// Sideways, and down.
    pub along: [Along; 2],
    /// Where it settles once scrolling stops.
    pub snap: Snap,
}

/// An element that scrolls, once it has a place.
#[derive(Clone, Copy, Default)]
pub(super) struct Placed {
    pub scroll: Scroll,
    /// Where it is on each axis.
    pub at: [f32; 2],
    /// How wide and how tall what is in it is.
    pub content: [f32; 2],
}

impl Placed {
    /// Clamp the drawn offset once layout has measured the content. Empty
    /// views may still be waiting for their data, and a literal offset is
    /// controlled by the program alone.
    pub(super) fn fit(&mut self, room: [f32; 2], offsets: &mut Offsets) {
        for (i, size) in room.into_iter().enumerate() {
            let along = self.scroll.along[i];
            let end = offset_limit(self.content[i], size);
            match along {
                Along::Own if self.at[i] > end => {
                    if self.at[i] > end + OFFSET_SLACK {
                        offsets.pending.push((self.scroll.id, i, end));
                    }
                    self.at[i] = end;
                }
                Along::Kept(at, control) => {
                    self.at[i] = at.min(end);
                    // A header and its body may share the same variable.
                    let (_, far) = offsets.ends.entry(control).or_insert((at, end));
                    *far = far.max(end);
                }
                _ => {}
            }
        }
    }
}

/// Where the elements that have no `offset` are, by their number, and the visit
/// that last had each.
#[derive(Default)]
pub(super) struct Offsets {
    visit: u64,
    pending: Vec<(usize, usize, f32)>,
    ends: FxHashMap<usize, (f32, f32)>,
    kept: FxHashMap<usize, ([f32; 2], u64)>,
}

impl Offsets {
    pub fn begin(&mut self) {
        self.visit += 1;
        self.ends.clear();
        self.pending.clear();
    }

    /// Forgets the ones this visit did not have: one that comes back starts
    /// again.
    pub fn end(&mut self) {
        let visit = self.visit;
        self.kept.retain(|_, (_, seen)| *seen == visit);
    }

    /// Where `scroll` is on each axis.
    pub fn place(&mut self, scroll: &Scroll) -> [f32; 2] {
        let mut own = [0.0; 2];
        if scroll.along.contains(&Along::Own) {
            let kept = self.kept.entry(scroll.id).or_default();
            kept.1 = self.visit;
            own = kept.0;
        }
        std::array::from_fn(|i| match scroll.along[i] {
            Along::Still => 0.0,
            Along::Own => own[i],
            Along::At(at) | Along::Kept(at, _) => at,
        })
    }
}

/// An axis something can move.
#[derive(Clone, Copy)]
pub(super) struct Axis {
    pub at: f32,
    /// How far it goes.
    pub most: f32,
    /// The control that keeps it, or none for the host.
    pub control: Option<usize>,
}

/// An element of the last frame that a person can scroll.
pub(super) struct Scroller {
    id: usize,
    pub axes: [Option<Axis>; 2],
    pub snap: Snap,
    /// Sorted, clamped child start offsets per axis for [`Snap::Item`].
    item_bounds: [Vec<f32>; 2],
    /// Its box in the window, and what of it the ones around it show.
    pub view: Rect,
    pub seen: Rect,
    /// The one around it.
    pub parent: Option<usize>,
}

/// Sub-pixel tolerance for "already on a snap boundary".
const SNAP_EPS: f32 = 0.5;
/// Renders of quiet (no wheel/trackpad input) before a snapped view settles.
const SETTLE_FRAMES: u64 = 4;
/// Fling velocity (px/s) above which release projects one boundary ahead.
const FLING_VELOCITY: f32 = 150.0;

impl Scroller {
    pub fn new(
        placed: &Placed,
        most: [f32; 2],
        [view, seen]: [Rect; 2],
        parent: Option<usize>,
        item_bounds: [Vec<f32>; 2],
    ) -> Option<Self> {
        let movable = |i: usize| {
            let control = match placed.scroll.along[i] {
                Along::Still | Along::At(_) => return None,
                Along::Own => None,
                Along::Kept(_, control) => Some(control),
            };
            Some(Axis {
                at: placed.at[i],
                most: most[i],
                control,
            })
        };
        let axes = [movable(0), movable(1)];
        axes.iter().any(Option::is_some).then_some(Self {
            id: placed.scroll.id,
            axes,
            snap: placed.scroll.snap,
            item_bounds,
            view,
            seen,
            parent,
        })
    }

    fn can_go(&self, by: [f32; 2]) -> bool {
        let moves = |(axis, by): (&Option<Axis>, f32)| {
            axis.is_some_and(|axis| can_scroll(axis.at, by, axis.most))
        };
        self.axes.iter().zip(by).any(moves)
    }

    /// The scrollable axis with travel (`most > 0`), vertical preferred.
    fn scrollable_axis(&self) -> Option<(usize, Axis, f32)> {
        let vp = [self.view.width, self.view.height];
        [1, 0].into_iter().find_map(|i| {
            let axis = self.axes[i].filter(|a| a.most > 0.0)?;
            Some((i, axis, vp[i]))
        })
    }

    /// Nearest rest offset on axis `i` without fling projection.
    fn snap_target(&self, i: usize, cur: f32, most: f32, vp: f32) -> Option<f32> {
        match self.snap {
            Snap::None => None,
            Snap::Page => (vp > 0.0).then(|| ((cur / vp).round() * vp).clamp(0.0, most)),
            Snap::Item => self.item_bounds[i]
                .iter()
                .copied()
                .min_by(|a, b| (a - cur).abs().total_cmp(&(b - cur).abs()))
                .map(|v| v.clamp(0.0, most)),
        }
    }

    /// Ordered boundary offsets on axis `i`, for fling projection.
    fn snap_bounds(&self, i: usize, most: f32, vp: f32) -> Option<std::borrow::Cow<'_, [f32]>> {
        match self.snap {
            Snap::None => None,
            Snap::Page => {
                if vp <= 0.0 {
                    return None;
                }
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let last = (most / vp).ceil().max(0.0) as usize;
                #[allow(clippy::cast_precision_loss)]
                let pages = (0..=last).map(|p| ((p as f32) * vp).min(most)).collect();
                Some(std::borrow::Cow::Owned(pages))
            }
            Snap::Item => Some(std::borrow::Cow::Borrowed(&self.item_bounds[i])),
        }
    }

    /// Target offset on release, projecting one boundary in the fling direction
    /// when `|vel|` exceeds [`FLING_VELOCITY`].
    fn snap_settle_target(&self, i: usize, cur: f32, most: f32, vp: f32, vel: f32) -> Option<f32> {
        let bounds = self.snap_bounds(i, most, vp)?;
        if bounds.is_empty() {
            return None;
        }
        let nearest = bounds
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (**a - cur).abs().total_cmp(&(**b - cur).abs()))
            .map(|(idx, _)| idx)?;
        let target = if vel > FLING_VELOCITY {
            bounds
                .iter()
                .position(|&b| b > cur + SNAP_EPS)
                .unwrap_or(nearest)
        } else if vel < -FLING_VELOCITY {
            bounds
                .iter()
                .rposition(|&b| b < cur - SNAP_EPS)
                .unwrap_or(nearest)
        } else {
            nearest
        };
        let target = target.clamp(nearest.saturating_sub(1), nearest + 1);
        Some(bounds[target].clamp(0.0, most))
    }
}

/// Something in an element that scrolls, by what a reader knows it by, for that
/// one to bring it into view.
pub(super) struct Reachable {
    pub id: AccessId,
    /// Its box in the window.
    pub rect: Rect,
    pub view: usize,
}

/// A press that scrolls as it moves.
#[derive(Clone, Copy)]
pub(super) struct Drag {
    pointer: PointerId,
    from: (f32, f32),
    pub id: usize,
    axes: [Option<Axis>; 2],
    /// Latest offset computed during this drag, for release snapping even
    /// before the next frame repaints.
    last_at: [f32; 2],
    /// Whether it is still a press on something that taps.
    pub waits: bool,
}

/// What scrolls in the last frame, and what scrolls it.
#[derive(Default)]
pub(super) struct Scrolling {
    pub corrected: bool,
    /// Whether a snapped view is waiting for quiet renders to settle.
    pub pending_snap: bool,
    frame_seq: u64,
    quiet: FxHashMap<usize, u64>,
    vel: FxHashMap<usize, f32>,
    vel_last: FxHashMap<usize, (f32, u64)>,
    /// What a person can scroll, each before what is in it.
    pub scrollers: Vec<Scroller>,
    /// What a reader can bring into view.
    pub reachable: Vec<Reachable>,
    /// Whether a reader goes through the frames. What is out of sight is in
    /// them then, as it goes through what there is and not through what shows.
    pub read: bool,
    /// The press that scrolls, or may.
    pub drag: Option<Drag>,
}

/// Where axis `i` of the element `id` goes.
type Move = (usize, usize, Axis, f32);

/// The two sides of a box along each axis.
fn sides(r: Rect) -> [[f32; 2]; 2] {
    [[r.x, r.x + r.width], [r.y, r.y + r.height]]
}

impl<V: View> Runtime<V> {
    /// Bring bound offsets back into range after painting, leaving half a
    /// pixel for integer bindings that round to the nearest pixel.
    pub(super) fn settle_offsets(&mut self) {
        let offsets = &mut self.scene.offsets;
        let mut changed = false;
        while let Some((id, axis, end)) = offsets.pending.pop() {
            changed |= offsets.set(id, axis, end);
        }
        for (&control, &(at, end)) in &offsets.ends {
            if at > end + OFFSET_SLACK {
                Self::report_overflow(self.view.input(Input::Slide {
                    control,
                    value: f64::from(end),
                }));
                changed = true;
            }
        }
        // Keep this frame's layout until the next visit. The offset is
        // current, but labels and other readers still show the drawn value.
        self.dirty |= changed;
        self.scrolling.corrected = changed;
    }

    /// Moves each of these axes, if it is not there already.
    fn scroll_all(&mut self, moves: impl IntoIterator<Item = Move>) {
        let mut own = false;
        for (id, i, axis, to) in moves {
            if to.to_bits() == axis.at.to_bits() {
                continue;
            }
            match axis.control {
                Some(control) => self.send_input(Input::Slide {
                    control,
                    value: f64::from(to),
                }),
                None => own |= self.scene.offsets.set(id, i, to),
            }
        }
        if own {
            self.dirty = true;
            self.refresh_rows();
        }
    }

    /// Turns a wheel, or moves two fingers, over what scrolls: the innermost
    /// that can go that way, or else the innermost, which stays where it is.
    pub(super) fn wheel(&mut self, event: &InputEvent) {
        let line = match (event.kind, &event.payload) {
            (EventKind::Wheel, Some(InputPayload::Wheel { precise: true, .. }))
            | (EventKind::Scroll, _) => 1.0,
            _ => WHEEL_LINE_PX,
        };
        let by = [event.delta.0 * line, event.delta.1 * line];
        // A field with more lines than it shows is inside whatever scrolls it.
        if self.wheel_field(event.pos, by[1]) {
            return;
        }
        let over = self
            .scrolling
            .scrollers
            .iter()
            .skip(self.layers.scrollers)
            .rev()
            .find(|s| s.seen.contains(event.pos.0, event.pos.1) && s.can_go(by));
        let Some(over) = over else {
            return;
        };
        let id = over.id;
        let snapped = over.snap != Snap::None;
        let moves = over.axes.into_iter().zip(by).enumerate();
        self.scroll_all(moves.filter_map(|(i, (axis, by))| {
            let axis = axis?;
            Some((id, i, axis, scrolled(axis.at, by, axis.most)))
        }));
        if snapped {
            self.scrolling.quiet.insert(id, self.scrolling.frame_seq);
            self.scrolling.pending_snap = true;
        }
    }

    /// Begins to scroll what is under a press, unless what it is on takes it. On
    /// something that only taps it waits for the press to go far enough to be no
    /// tap.
    pub(super) fn grab(&mut self, event: &InputEvent) {
        let handlers = &self.scene.tree.handlers;
        let answers = |item: &Item, to: &[Event]| {
            let on = handlers.get(item.on.start..item.on.end);
            on.is_some_and(|on| on.iter().any(|(event, _)| to.contains(event)))
        };
        let (mut claimed, mut waits) = (false, true);
        let over = self.items.iter().skip(self.layers.floor);
        for item in over.filter(|item| item.takes(event.pos)) {
            let (taps, drags) = match item.kind {
                Use::Actions => (
                    answers(item, &[Event::Tap, Event::Down]),
                    answers(item, &[Event::DragStart, Event::Drag]),
                ),
                _ => (true, true),
            };
            claimed |= !item.through && (taps || drags);
            waits &= !drags;
        }
        // One that holds the thing that taps, as a list that takes the arrow
        // keys does, does not keep the press from scrolling what is in it.
        if let Some(focused) = self.focusable_at(event.pos) {
            waits &= !answers(&self.items[focused], &[Event::Tap, Event::Down]);
        }
        self.scrolling.drag = None;
        if claimed && !waits {
            return;
        }
        let under = |s: &&Scroller| s.seen.contains(event.pos.0, event.pos.1);
        self.scrolling.drag = self
            .scrolling
            .scrollers
            .iter()
            .skip(self.layers.scrollers)
            .rev()
            .find(under)
            .map(|s| Drag {
                pointer: event.pointer,
                from: event.pos,
                id: s.id,
                axes: s.axes,
                last_at: std::array::from_fn(|i| s.axes[i].map_or(0.0, |a| a.at)),
                waits: claimed,
            });
    }

    /// Moves what a press took hold of along with it.
    pub(super) fn pull(&mut self, event: &InputEvent) {
        let Some(mut drag) = self
            .scrolling
            .drag
            .filter(|drag| drag.pointer == event.pointer)
        else {
            return;
        };
        let by = [event.pos.0 - drag.from.0, event.pos.1 - drag.from.1];
        if drag.waits {
            if by[0].hypot(by[1]) <= TAP_SLOP {
                return;
            }
            // It is no tap any more.
            drag.waits = false;
            self.scrolling.drag = Some(drag);
            self.press = None;
            self.touched();
        }
        let now = |id: usize, i: usize| {
            let scroller = self.scrolling.scrollers.iter().find(|s| s.id == id)?;
            scroller.axes[i].map(|axis| axis.at)
        };
        let mut last_at = drag.last_at;
        let mut moves: Vec<Move> = Vec::new();
        for (i, (axis, by)) in drag.axes.into_iter().zip(by).enumerate() {
            let Some(from) = axis else { continue };
            let Some(cur) = now(drag.id, i) else { continue };
            let to = scrolled(from.at, by, from.most);
            last_at[i] = to;
            moves.push((drag.id, i, Axis { at: cur, ..from }, to));
        }
        drag.last_at = last_at;
        self.scrolling.drag = Some(drag);
        if let Some(axis_idx) = self
            .scrolling
            .scrollers
            .iter()
            .find(|s| s.id == drag.id)
            .and_then(|s| s.scrollable_axis().map(|(i, _, _)| i))
        {
            let offset = last_at[axis_idx];
            if let Some((prev_off, prev_t)) = self.scrolling.vel_last.get(&drag.id).copied() {
                let dt = event.time_ms.saturating_sub(prev_t);
                if dt > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    let vel = (offset - prev_off) / (dt as f32 / 1000.0);
                    self.scrolling.vel.insert(drag.id, vel);
                }
            }
            self.scrolling
                .vel_last
                .insert(drag.id, (offset, event.time_ms));
        }
        self.scroll_all(moves);
    }

    /// Snaps `id` to its target boundary when a drag finishes.
    pub(super) fn snap_release(&mut self, drag: Drag) {
        let id = drag.id;
        let vel = self.scrolling.vel.remove(&id).unwrap_or(0.0);
        self.scrolling.vel_last.remove(&id);
        let Some(s) = self.scrolling.scrollers.iter().find(|s| s.id == id) else {
            return;
        };
        if s.snap == Snap::None {
            return;
        }
        let Some((i, axis, vp)) = s.scrollable_axis() else {
            return;
        };
        let cur = drag.last_at[i];
        let Some(target) = s.snap_settle_target(i, cur, axis.most, vp, vel) else {
            return;
        };
        if (cur - target).abs() < SNAP_EPS {
            return;
        }
        self.scrolling.quiet.remove(&id);
        self.scroll_all([(id, i, Axis { at: cur, ..axis }, target)]);
    }

    /// Once a snapped view has gone quiet for [`SETTLE_FRAMES`] renders without
    /// scroll input, settle it to its nearest boundary.
    pub(super) fn settle_snaps(&mut self) {
        self.scrolling.frame_seq = self.scrolling.frame_seq.wrapping_add(1);
        self.scrolling.pending_snap = false;
        let drag_id = self.scrolling.drag.filter(|d| !d.waits).map(|d| d.id);
        let mut moves: Vec<Move> = Vec::new();
        let mut waiting = false;
        for s in &self.scrolling.scrollers {
            if s.snap == Snap::None || drag_id == Some(s.id) {
                continue;
            }
            let Some((i, axis, vp)) = s.scrollable_axis() else {
                continue;
            };
            if vp <= 0.0 {
                continue;
            }
            let Some(boundary) = s.snap_target(i, axis.at, axis.most, vp) else {
                continue;
            };
            if (axis.at - boundary).abs() < SNAP_EPS {
                continue;
            }
            let quiet = self
                .scrolling
                .quiet
                .get(&s.id)
                .map_or(SETTLE_FRAMES, |last| {
                    self.scrolling.frame_seq.saturating_sub(*last)
                });
            if quiet >= SETTLE_FRAMES {
                moves.push((s.id, i, axis, boundary));
            } else {
                waiting = true;
            }
        }
        self.scrolling.pending_snap = waiting;
        if !moves.is_empty() {
            self.scroll_all(moves);
        }
    }

    /// Scrolls what is around something until it shows, as far as that goes.
    fn show(&mut self, mut rect: Rect, view: usize) {
        let mut moves: Vec<Move> = Vec::new();
        let mut next = Some(view);
        while let Some(scroller) = next.and_then(|i| self.scrolling.scrollers.get(i)) {
            let view = sides(scroller.view);
            for (i, axis) in scroller.axes.into_iter().enumerate() {
                let Some(axis) = axis else { continue };
                let by = into_view(sides(rect)[i], view[i]);
                let to = scrolled(axis.at, by, axis.most);
                let went = axis.at - to;
                if i == 0 {
                    rect.x += went;
                } else {
                    rect.y += went;
                }
                moves.push((scroller.id, i, axis, to));
            }
            // What the ones around it have to show is what this one does.
            rect = rect.intersect(scroller.view);
            next = scroller.parent;
        }
        self.scroll_all(moves);
    }

    /// [`show`](Self::show)s the element a reader calls `id`.
    pub(super) fn show_told(&mut self, id: AccessId) {
        let found = self.scrolling.reachable.iter().rev().find(|r| r.id == id);
        if let Some((rect, view)) = found.map(|r| (r.rect, r.view)) {
            self.show(rect, view);
        }
    }

    /// [`show`](Self::show)s what has the keyboard, when it got it in a way that
    /// shows it.
    pub(super) fn show_focus(&mut self, target: Target) {
        let Some(item) = self.find(target).map(|at| &self.items[at]) else {
            return;
        };
        let [x, y, w, h] = item.rect;
        if let Some(view) = item.scroller {
            self.show(item.drawn.bounds_of(Rect::new(x, y, w, h)), view);
        }
    }
}

impl Offsets {
    /// Puts axis `i` of `id` at `to`, and says whether there is such a one.
    fn set(&mut self, id: usize, i: usize, to: f32) -> bool {
        let kept = self.kept.get_mut(&id);
        kept.map(|(at, _)| at[i] = to).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scroller(snap: Snap, most: [f32; 2], view: Rect, item_bounds: [Vec<f32>; 2]) -> Scroller {
        let placed = Placed {
            scroll: Scroll {
                id: 1,
                along: [Along::Own, Along::Own],
                snap,
            },
            at: [0.0, 0.0],
            content: [view.width + most[0], view.height + most[1]],
        };
        Scroller::new(&placed, most, [view, view], None, item_bounds).unwrap()
    }

    #[test]
    fn snap_none_never_returns_a_target() {
        let s = scroller(
            Snap::None,
            [600.0, 0.0],
            Rect::new(0.0, 0.0, 300.0, 200.0),
            [Vec::new(), Vec::new()],
        );
        assert_eq!(s.snap_target(0, 120.0, 600.0, 300.0), None);
        assert_eq!(s.snap_settle_target(0, 120.0, 600.0, 300.0, 500.0), None);
    }

    #[test]
    fn snap_page_settles_to_nearest_and_projects_fling() {
        let s = scroller(
            Snap::Page,
            [900.0, 0.0],
            Rect::new(0.0, 0.0, 300.0, 200.0),
            [Vec::new(), Vec::new()],
        );
        assert_eq!(s.snap_target(0, 120.0, 900.0, 300.0), Some(0.0));
        assert_eq!(s.snap_target(0, 180.0, 900.0, 300.0), Some(300.0));
        // Slow release stays on nearest.
        assert_eq!(
            s.snap_settle_target(0, 120.0, 900.0, 300.0, 50.0),
            Some(0.0)
        );
        // Forward fling advances one page past current offset.
        assert_eq!(
            s.snap_settle_target(0, 120.0, 900.0, 300.0, FLING_VELOCITY + 10.0),
            Some(300.0)
        );
        // Backward fling goes back one page.
        assert_eq!(
            s.snap_settle_target(0, 480.0, 900.0, 300.0, -(FLING_VELOCITY + 10.0)),
            Some(300.0)
        );
        // Clamped at the end.
        assert_eq!(
            s.snap_settle_target(0, 880.0, 900.0, 300.0, FLING_VELOCITY + 10.0),
            Some(900.0)
        );
    }

    #[test]
    fn snap_item_settles_to_child_boundaries_and_respects_fling() {
        let s = scroller(
            Snap::Item,
            [500.0, 0.0],
            Rect::new(0.0, 0.0, 300.0, 100.0),
            [vec![0.0, 140.0, 320.0, 500.0], Vec::new()],
        );
        assert_eq!(s.snap_target(0, 100.0, 500.0, 300.0), Some(140.0));
        assert_eq!(
            s.snap_settle_target(0, 100.0, 500.0, 300.0, -(FLING_VELOCITY + 1.0)),
            Some(0.0)
        );
        assert_eq!(
            s.snap_settle_target(0, 150.0, 500.0, 300.0, FLING_VELOCITY + 1.0),
            Some(320.0)
        );
    }
}
