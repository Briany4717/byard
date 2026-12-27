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

/// How an element scrolls what is in it, given right before it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    /// The element, from one visit to the next.
    pub id: usize,
    /// Sideways, and down.
    pub along: [Along; 2],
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
    /// Its box in the window, and what of it the ones around it show.
    pub view: Rect,
    pub seen: Rect,
    /// The one around it.
    pub parent: Option<usize>,
}

impl Scroller {
    pub fn new(
        placed: &Placed,
        most: [f32; 2],
        [view, seen]: [Rect; 2],
        parent: Option<usize>,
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
    id: usize,
    axes: [Option<Axis>; 2],
    /// Whether it is still a press on something that taps.
    waits: bool,
}

/// What scrolls in the last frame, and what scrolls it.
#[derive(Default)]
pub(super) struct Scrolling {
    pub corrected: bool,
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
        let moves = over.axes.into_iter().zip(by).enumerate();
        self.scroll_all(moves.filter_map(|(i, (axis, by))| {
            let axis = axis?;
            Some((id, i, axis, scrolled(axis.at, by, axis.most)))
        }));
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
        let moves: Vec<Move> = drag
            .axes
            .into_iter()
            .zip(by)
            .enumerate()
            .filter_map(|(i, (axis, by))| {
                let from = axis?;
                let axis = Axis {
                    at: now(drag.id, i)?,
                    ..from
                };
                Some((drag.id, i, axis, scrolled(from.at, by, from.most)))
            })
            .collect();
        self.scroll_all(moves);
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
