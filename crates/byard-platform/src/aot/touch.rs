//! The pointer and the keyboard over a view, by the interpreter's rules
//! (RFC-0003 E3, E4 and E8).

use std::ops::Range;

use byard_core::access::{AccessId, AccessRole, ActivationKeys};
use byard_core::atlas::layout::parse_grid_template;
use byard_core::controls::{DOUBLE_TAP_MS, LONG_PRESS_MS, TAP_MS, TAP_SLOP};
use byard_core::edit::FieldFont;
use byard_core::frame::{Rect, Transform};
use byard_core::{InputEvent, PointerId};

use super::area::{Details, Event, Target, Touch};
use super::style::Flow;
use super::{Input, Runtime, View};

pub(super) const CONTROL_ID_BASE: u32 = 1 << 30;
pub(super) const BUTTON_ID_BASE: u32 = 1 << 31;

fn outside_surface((w, h): (f32, f32), (x, y): (f32, f32)) -> bool {
    w > 0.0 && h > 0.0 && (x < 0.0 || y < 0.0 || x > w || y > h)
}

/// Advance once, wrapping to the first stop on entry or at the end.
fn adjacent(mut stops: impl Iterator<Item = Target>, focus: Option<Target>) -> Option<Target> {
    let first = stops.next()?;
    if let Some(current) = focus
        && (current == first || stops.any(|id| id == current))
    {
        return stops.next().or(Some(first));
    }
    Some(first)
}

impl Target {
    /// What an assistive technology knows it by.
    pub(super) fn access_id(self) -> Option<AccessId> {
        let (at, base) = match self {
            Self::Action(at) => (at, BUTTON_ID_BASE),
            Self::Control(at) => (at, CONTROL_ID_BASE),
        };
        let at = u32::try_from(at).ok().filter(|&at| at < CONTROL_ID_BASE)?;
        Some(AccessId(base | at))
    }
}

/// What using an element does.
pub(super) enum Use {
    /// It runs its actions.
    Actions,
    TextField {
        value: String,
        font: FieldFont,
        /// Padding around the text (`[top, right, bottom, left]`).
        padding: [f32; 4],
        /// Whether the field holds multiple lines.
        multi: bool,
    },
    /// A switch or a checkbox.
    Toggle,
    /// One of the buttons of a group, which has a number.
    Radio { group: usize, picked: bool },
    Slider {
        value: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
    },
}

/// What the arrow keys go through, by its place in the tree. A radio group picks
/// what they reach; the others wait for a press.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Group {
    Radios(usize),
    Tabs(usize),
    Grid(usize),
    Menu(usize),
}

impl Group {
    /// The one that begins at the item `at` of the tree, for its role.
    pub fn of(role: AccessRole, at: usize) -> Option<Self> {
        Some(match role {
            AccessRole::RadioGroup => Self::Radios(at),
            AccessRole::TabList => Self::Tabs(at),
            AccessRole::Grid => Self::Grid(at),
            AccessRole::Menu => Self::Menu(at),
            _ => return None,
        })
    }
}

/// An element of the last frame that can be used.
#[allow(clippy::struct_excessive_bools)]
pub(super) struct Item {
    pub target: Target,
    pub group: Option<(Group, bool)>,
    pub kind: Use,
    /// Where it is laid out.
    pub rect: [f32; 4],
    /// Where a press counts as one on it, which is more for a small one.
    pub area: [f32; 4],
    /// Where both are drawn.
    pub drawn: Transform,
    pub enabled: bool,
    /// Its place in the tree, to one past the last thing in it.
    pub within: Range<usize>,
    /// What of the window the ones that scroll it show, when any does.
    pub seen: Option<Rect>,
    /// The layer it is in, as [`Layers::at`](super::layers::Layers::at).
    pub layer: usize,
    /// The innermost of those a person can scroll, among the runtime's.
    pub scroller: Option<usize>,
    /// What it answers to, among the tree's.
    pub on: Range<usize>,
    /// Whether it can have the keyboard.
    pub focusable: bool,
    /// Whether it is drawn another way under the pointer or a press.
    pub tracked: bool,
    pub drop_accept: [bool; 4],
    pub drag_region: bool,
    /// Whether the pointer goes through it.
    pub through: bool,
    /// The keys that press it.
    pub keys: ActivationKeys,
}

impl Item {
    /// A place in the window, where this one was laid out.
    pub fn local(&self, (x, y): (f32, f32)) -> (f32, f32) {
        if self.drawn.is_identity() {
            return (x, y);
        }
        self.drawn.undo_point([x, y]).into()
    }

    /// Whether `at` is where it can be seen, scrolled as it is.
    fn shows(&self, (x, y): (f32, f32)) -> bool {
        self.seen.is_none_or(|seen| seen.contains(x, y))
    }

    /// Whether a press at `at` is one on it.
    pub fn takes(&self, at: (f32, f32)) -> bool {
        self.shows(at) && holds(self.area, self.local(at))
    }

    /// Whether `at` is on it, and not only near.
    fn holds(&self, at: (f32, f32)) -> bool {
        self.shows(at) && holds(self.rect, self.local(at))
    }
}

/// The layer something is in, and its place in the tree.
type Place = Option<(usize, usize)>;

/// A press that is held.
pub(super) struct Press {
    pub pointer: PointerId,
    /// The element it began on, while there is one.
    pub on: Option<Target>,
    pub pos: (f32, f32),
    pub(super) cursor: Option<super::cursor::Capture>,
    pub(super) time_ms: u64,
    clock_ms: u64,
    /// Whether it went far enough to be a drag.
    far: bool,
    offered: bool,
    /// Whether it was told of as a long one.
    long: bool,
}

/// The tap before this one: when, and on what.
pub(super) type LastTap = Option<(u64, Target)>;

pub(super) fn holds([x, y, w, h]: [f32; 4], (px, py): (f32, f32)) -> bool {
    px >= x && px <= x + w && py >= y && py <= y + h
}

/// Whether all of `inner` is in `outer`.
fn encloses(outer: [f32; 4], inner: [f32; 4]) -> bool {
    let along =
        |i: usize| outer[i] <= inner[i] && inner[i] + inner[i + 2] <= outer[i] + outer[i + 2];
    along(0) && along(1)
}

impl<V: View> Runtime<V> {
    /// The action `item` runs when `what` happens to it.
    fn action(&self, item: &Item, what: Event) -> Option<usize> {
        let on = self.scene.tree.handlers.get(item.on.start..item.on.end)?;
        let last = on.iter().rev().find(|(event, _)| *event == what);
        last.map(|&(_, action)| action)
    }

    fn answers(&self, item: &Item, what: Event) -> bool {
        match item.kind {
            Use::Toggle | Use::Radio { .. } if what == Event::Tap => true,
            Use::TextField { .. } if what == Event::DoubleTap && item.enabled => true,
            _ => self.action(item, what).is_some(),
        }
    }

    /// The topmost of the items `keep` keeps whose area holds `at`. An area
    /// that was grown past its element is only for the space around it, so it
    /// does not take what is on another, unless that one holds it.
    fn topmost(&self, at: (f32, f32), keep: impl Fn(&Item) -> bool) -> Option<usize> {
        self.topmost_from(self.layers.floor, at, keep)
    }

    /// The same of the items from `first` on, as the ones before are under a layer.
    fn topmost_from(
        &self,
        first: usize,
        at: (f32, f32),
        keep: impl Fn(&Item) -> bool,
    ) -> Option<usize> {
        let mut under = self
            .items
            .iter()
            .enumerate()
            .skip(first)
            .rev()
            .filter(|(_, item)| !item.through && item.takes(at) && keep(item));
        let (top, item) = under.next()?;
        if item.holds(at) {
            return Some(top);
        }
        let on = |other: &Item| {
            other.holds(at) && !(other.drawn == item.drawn && encloses(other.rect, item.rect))
        };
        let other = under.find(|(_, other)| on(other));
        Some(other.map_or(top, |(other, _)| other))
    }

    /// What the pointer is on at `at`: what answers to anything, or else what
    /// is only drawn another way under it.
    pub(super) fn hit(&self, at: (f32, f32)) -> Option<usize> {
        let used = |item: &Item| !matches!(item.kind, Use::Actions) || !item.on.is_empty();
        self.topmost(at, used).or_else(|| {
            let shown = |item: &Item| item.tracked && !item.through && item.takes(at);
            let over = self.items.iter().enumerate().skip(self.layers.floor);
            over.rev().find_map(|(at, item)| shown(item).then_some(at))
        })
    }

    pub(super) fn focusable_at(&self, at: (f32, f32)) -> Option<usize> {
        self.topmost_from(self.layers.focus, at, |item| item.focusable && item.enabled)
    }

    /// The element a press at `at` is the business of.
    pub(super) fn press_owner(&self, at: (f32, f32)) -> Option<usize> {
        self.topmost(at, |item| self.takes_press(item))
            .max(self.focusable_at(at))
    }

    fn takes_press(&self, item: &Item) -> bool {
        let on = self.scene.tree.handlers.get(item.on.start..item.on.end);
        !matches!(item.kind, Use::Actions)
            || on.is_some_and(|on| on.iter().any(|(event, _)| event.is_press()))
    }

    /// Publish in paint order so controls above a title bar keep their presses.
    pub(super) fn publish_window_regions(&self, frame: &mut byard_core::frame::RenderFrame) {
        if !self.scene.tree.has_drag_regions {
            return;
        }
        for (order, item) in self.items.iter().enumerate().skip(self.layers.floor) {
            if item.through {
                continue;
            }
            let region = |[x, y, w, h]: [f32; 4]| {
                let rect = Rect::new(x, y, w, h);
                byard_core::frame::HitRegion {
                    rect: item.seen.map_or(rect, |clip| rect.intersect(clip)),
                    frame: (!item.drawn.is_identity()).then_some(item.drawn),
                    order: u32::try_from(order).unwrap_or(u32::MAX),
                }
            };
            if item.drag_region {
                frame.push_drag_region(region(item.rect));
            }
            if item.tracked || item.focusable || self.takes_press(item) {
                frame.push_press_region(region(item.area));
            }
        }
    }

    pub(super) fn find(&self, target: Target) -> Option<usize> {
        self.items.iter().position(|item| item.target == target)
    }

    fn place_of(&self, target: Option<Target>) -> Place {
        let item = &self.items[self.find(target?)?];
        Some((item.layer, item.within.start))
    }

    pub(super) fn run(&mut self, action: usize, with: &Details<'_>) {
        Self::report_overflow(self.view.activate(action, with));
        self.dirty = true;
        self.refresh_rows();
    }

    /// What an event of the pointer hands to `item`: where it is there, and how
    /// far it went from where the press began.
    fn details(&self, item: &Item) -> Details<'static> {
        let at = self.pointer.unwrap_or_default();
        let from = self.press.as_ref().map_or(at, |press| press.pos);
        let ([left, top, width, height], (x, y)) = (item.rect, item.local(at));
        let (sx, sy) = item.local(from);
        Details {
            x: f64::from(x - left),
            y: f64::from(y - top),
            width: f64::from(width),
            height: f64::from(height),
            dx: f64::from(x - sx),
            dy: f64::from(y - sy),
            ..Details::default()
        }
    }

    pub(super) fn receive_drop(&mut self, event: &InputEvent) {
        use byard_core::DropKind::{Files, Image, Text, Urls};
        use byard_core::{EventKind, InputPayload};
        let data = match &event.payload {
            Some(InputPayload::Drop(data)) if event.kind != EventKind::DragLeave => Some(data),
            _ => None,
        };
        let index = data.and_then(|data| {
            let offered = [Files, Urls, Text, Image].map(|kind| data.has(kind));
            self.topmost(event.pos, |item| {
                item.drop_accept
                    .into_iter()
                    .zip(offered)
                    .any(|(want, has)| want && has)
            })
        });
        let target = index.map(|i| self.items[i].target);
        if target != self.drop_hover {
            self.happen_to(self.drop_hover, Event::DragLeave);
            self.drop_hover = target;
            self.touched();
        }
        let what = if event.kind == EventKind::Drop {
            Event::Drop
        } else {
            Event::DragOver
        };
        if let (Some(i), Some(data)) = (index, data)
            && self.items[i].enabled
            && let Some(action) = self.action(&self.items[i], what)
        {
            let item = &self.items[i];
            let (x, y) = item.local(event.pos);
            self.run(
                action,
                &Details {
                    x: f64::from(x - item.rect[0]),
                    y: f64::from(y - item.rect[1]),
                    files: &data.files,
                    urls: &data.urls,
                    text: data.text.as_deref(),
                    image: data.image.as_deref(),
                    ..Details::default()
                },
            );
        }
        if what == Event::Drop {
            let old = self.drop_hover.take();
            self.happen_to(old, Event::DragLeave);
            self.touched();
        }
    }

    /// Does what `what` does to the item at `index`, if it takes input.
    pub(super) fn happen(&mut self, index: usize, what: Event) {
        let Some(item) = self.items.get(index).filter(|item| item.enabled) else {
            return;
        };
        match (&item.kind, item.target) {
            (Use::Toggle | Use::Radio { picked: false, .. }, Target::Control(control))
                if what == Event::Tap =>
            {
                self.send_input(Input::Toggle { control });
            }
            // The one that is picked already.
            (Use::Radio { .. }, _) if what == Event::Tap => {}
            _ => {
                if let Some(action) = self.action(item, what) {
                    let mut with = self.details(item);
                    if what == Event::DragEnd {
                        let at = self.pointer.unwrap_or_default();
                        with.outside = outside_surface(self.size, at);
                        with.screen_x = f64::from(at.0 + self.window_origin.0);
                        with.screen_y = f64::from(at.1 + self.window_origin.1);
                    }
                    self.run(action, &with);
                }
            }
        }
    }

    /// Does what `what` does to `target`, while it is there.
    fn happen_to(&mut self, target: Option<Target>, what: Event) {
        if let Some(index) = target.and_then(|target| self.find(target)) {
            self.happen(index, what);
        }
    }

    /// Does what `what` does to the topmost element that answers to it at
    /// `at`. A press is one element's alone: one above it that takes presses
    /// has it, even if this is nothing to that one. A long one is not, so it
    /// reaches what is around the element that takes the tap.
    fn happen_at(&mut self, at: (f32, f32), what: Event) {
        let Some(index) = self.topmost(at, |item| self.answers(item, what)) else {
            return;
        };
        if what.is_press()
            && what != Event::LongPress
            && self
                .press_owner(at)
                .is_some_and(|owner| self.items[owner].target != self.items[index].target)
        {
            return;
        }
        self.happen(index, what);
    }

    pub(super) fn secondary(&mut self, at: (f32, f32)) -> bool {
        let Some(index) = self.topmost(at, |item| {
            self.answers(item, Event::Context) || self.answers(item, Event::Secondary)
        }) else {
            return false;
        };
        self.by_key = false;
        let owner = self.action(&self.items[index], Event::Context);
        if let Some(action) = self.action(&self.items[index], Event::Secondary) {
            self.run(action, &Details::default());
        }
        let Some(owner) = owner else {
            return true;
        };
        if !self.open_context(owner, at) {
            self.run(
                owner,
                &Details {
                    x: f64::from(at.0),
                    y: f64::from(at.1),
                    ..Details::default()
                },
            );
        }
        true
    }

    /// Deliver the raw gesture before applying default scrolling or navigation.
    pub(super) fn gesture(&mut self, event: &InputEvent) {
        use byard_core::platform::{EventKind, InputPayload};
        let (phase, precise) = event.gesture();
        let mut details = Details {
            phase: phase.as_str(),
            precise,
            ..Details::default()
        };
        let what = match (event.kind, &event.payload) {
            (EventKind::Wheel, _) => {
                details.dx = f64::from(event.delta.0);
                details.dy = f64::from(event.delta.1);
                Event::Wheel
            }
            (EventKind::Pinch, Some(InputPayload::Pinch { scale, .. })) => {
                details.amount = *scale;
                Event::Pinch
            }
            (EventKind::Rotate, Some(InputPayload::Rotate { angle, .. })) => {
                details.amount = *angle;
                Event::Rotate
            }
            (
                EventKind::Swipe,
                Some(InputPayload::Swipe {
                    direction,
                    progress,
                    ..
                }),
            ) => {
                details.amount = *progress;
                details.direction = direction.as_str();
                Event::Swipe
            }
            (EventKind::SmartZoom, Some(InputPayload::SmartZoom { at })) => {
                details.x = f64::from(at.0);
                details.y = f64::from(at.1);
                Event::SmartZoom
            }
            _ => return,
        };
        if let Some(index) = self.topmost(event.pos, |item| self.answers(item, what))
            && self.items[index].enabled
            && let Some(action) = self.action(&self.items[index], what)
        {
            self.run(action, &details);
        }
    }

    /// Which elements the pointer and the keyboard are on.
    pub(super) fn touch_now(&self) -> Touch {
        Touch {
            hovered: self.hovered,
            drop_target: self.drop_hover,
            pressed: self.press.as_ref().and_then(|press| press.on).or(self.held),
            focused: self.focus,
            focus_visible: self.focus_visible,
            dragging: self.press.as_ref().is_some_and(|press| press.far),
        }
    }

    /// Tells the view which elements those are, and draws it again if that
    /// shows.
    pub(super) fn touched(&mut self) {
        let touch = self.touch_now();
        let previous = std::mem::replace(&mut self.touch, touch);
        if previous == touch {
            return;
        }
        self.dirty |= self.scene.glows.answers();
        let path_changed = previous.focused != touch.focused && self.sync_focus_path();
        if self.view.touched(touch) || path_changed {
            self.dirty = true;
            self.refresh_rows();
        }
    }

    pub(super) fn sync_focus_path(&mut self) -> bool {
        // Keep both scans lazy for views that never read focus_within.
        let items = &self.items;
        let mut path = self.focus.into_iter().flat_map(|target| {
            let place = items.iter().find(|item| item.target == target);
            items.iter().filter_map(move |item| {
                let focused = place?;
                (item.layer == focused.layer && item.within.contains(&focused.within.start))
                    .then_some(item.target)
            })
        });
        self.view.focus_path(&mut path)
    }

    /// What `leave` and `enter` run when the pointer or the keyboard goes from
    /// `old` to `new`. An element is entered when it comes to it or to anything
    /// in it, and left when it leaves all of that: the innermost is left first,
    /// and entered last.
    fn crossed(
        &self,
        [leave, enter]: [Event; 2],
        old: Option<Target>,
        new: Option<Target>,
    ) -> Vec<(usize, Details<'static>)> {
        let (from, to) = (self.place_of(old), self.place_of(new));
        let over = |what: Event, now: Place, before: Place| {
            // What is in a layer is over what that is written in, and not in it.
            let holds = |item: &Item, at: Place| {
                at.is_some_and(|(layer, at)| item.layer == layer && item.within.contains(&at))
            };
            let mut out: Vec<(usize, usize, Details<'static>)> = self
                .items
                .iter()
                .filter(|item| item.enabled && holds(item, now) && !holds(item, before))
                .filter_map(|item| {
                    let action = self.action(item, what)?;
                    Some((item.within.len(), action, self.details(item)))
                })
                .collect();
            out.sort_by_key(|&(size, ..)| size);
            out
        };
        let mut out = over(leave, from, to);
        let mut entered = over(enter, to, from);
        entered.reverse();
        out.append(&mut entered);
        out.into_iter()
            .map(|(_, action, with)| (action, with))
            .collect()
    }

    /// Gives the keyboard to `new`. `visible` says it shows that it has it: a
    /// key brought it there, or it is a text field.
    pub(super) fn give_focus(&mut self, new: Option<Target>, visible: bool) {
        let visible = visible && new.is_some();
        if self.focus == new {
            self.focus_visible |= visible;
            self.touched();
            return;
        }
        let shown = new.filter(|_| visible);
        let edge = |this: &Self, target: Option<Target>, what| {
            let item = this.items.get(this.find(target?)?)?;
            this.action(item, what).filter(|_| item.enabled)
        };
        let blur = edge(self, self.focus, Event::Blur);
        let focus = edge(self, new, Event::Focus);
        let crossed = self.crossed([Event::FocusOut, Event::FocusIn], self.focus, new);
        self.focus = new;
        self.focus_visible = visible;
        self.dirty = true;
        for action in [blur, focus].into_iter().flatten() {
            self.run(action, &Details::default());
        }
        for (action, with) in crossed {
            self.run(action, &with);
        }
        self.drop_unfocused_preedit();
        self.touched();
        if let Some(target) = shown {
            self.show_focus(target);
        }
    }

    /// What Tab goes through of the items from `from` on, in order.
    fn stops(&self, from: usize) -> Vec<Target> {
        let live = self
            .items
            .iter()
            .skip(from)
            .filter(|item| item.focusable && item.enabled);
        // Each group contributes one stop at its focused, selected or first enabled member.
        let mut chosen = std::collections::HashMap::new();
        for item in live.clone() {
            if let Some((group, selected)) = item.group {
                let rank = (self.focus == Some(item.target), selected);
                let entry = chosen.entry(group).or_insert((rank, item.target));
                if entry.0 < rank {
                    *entry = (rank, item.target);
                }
            }
        }
        live.filter(|item| {
            item.group.is_none_or(|(group, _)| {
                chosen.get(&group).is_some_and(|&(_, id)| id == item.target)
            })
        })
        .map(|item| item.target)
        .collect()
    }

    /// The first of them.
    pub(super) fn first_stop(&self, from: usize) -> Option<Target> {
        self.stops(from).first().copied()
    }

    pub(super) fn cycle_focus(&mut self, reverse: bool) {
        let stops = self.stops(self.layers.focus).into_iter();
        let next = if reverse {
            adjacent(stops.rev(), self.focus)
        } else {
            adjacent(stops, self.focus)
        };
        if let Some(target) = next {
            self.give_focus(Some(target), true);
        }
    }

    pub(super) fn pointer_down(&mut self, event: &InputEvent) {
        self.grab(event);
        let on = self.hit(event.pos).map(|at| self.items[at].target);
        self.press = Some(Press {
            pointer: event.pointer,
            on,
            pos: event.pos,
            cursor: self.scene.cursors.press(event.pos, on),
            time_ms: event.time_ms,
            clock_ms: self.now_ms,
            far: false,
            offered: false,
            long: false,
        });
        self.happen_at(event.pos, Event::Down);
        let owner = self.press_owner(event.pos);
        if let Some(at) = owner.filter(|&at| self.items[at].enabled)
            && let Target::Control(control) = self.items[at].target
        {
            match self.items[at].kind {
                Use::Slider { .. } => {
                    self.dragging_slider = Some((event.pointer, control));
                    self.slider_at(control, event.pos);
                }
                Use::TextField { .. } => {
                    self.dragging_field = Some((event.pointer, control));
                    self.press_field(at, event);
                }
                Use::Toggle | Use::Radio { .. } | Use::Actions => {}
            }
        }
        // A press on nothing that takes the keyboard leaves it where it is.
        if let Some(at) = self.focusable_at(event.pos) {
            let item = &self.items[at];
            let shows = matches!(item.kind, Use::TextField { .. });
            self.give_focus(Some(item.target), shows);
        }
        self.touched();
        // Last, as it puts another screen under the finger.
        if self.swipe_from(event.pos) {
            self.scrolling.drag = None;
        }
    }

    pub(super) fn pointer_move(&mut self, event: &InputEvent) {
        if let Some(press) = &mut self.press {
            if press.pointer != event.pointer {
                return;
            }
            let (dx, dy) = (event.pos.0 - press.pos.0, event.pos.1 - press.pos.1);
            let begins = !press.far && press.on.is_some() && dx.hypot(dy) > TAP_SLOP;
            press.far |= dx.hypot(dy) > TAP_SLOP;
            let dragged = press.on.filter(|_| press.far);
            let offer =
                dragged.is_some() && !press.offered && outside_surface(self.size, event.pos);
            press.offered |= offer;
            self.happen_at(event.pos, Event::Move);
            if begins {
                self.happen_to(dragged, Event::DragStart);
            }
            self.happen_to(dragged, Event::Drag);
            if offer {
                self.happen_to(dragged, Event::DragOut);
            }
            self.touched();
        } else {
            self.happen_at(event.pos, Event::Move);
            self.hover(event.pos);
        }
        if let Some((pointer, control)) = self.dragging_slider {
            if pointer == event.pointer {
                self.slider_at(control, event.pos);
            }
        } else if let Some((pointer, control)) = self.dragging_field
            && pointer == event.pointer
        {
            self.drag_field(control, event.pos);
        }
        if !self.swipe_to(event.pos.0) {
            self.pull(event);
        }
    }

    /// Moves the pointer to `at`.
    fn hover(&mut self, at: (f32, f32)) {
        let new = self.hit(at).map(|at| self.items[at].target);
        let old = std::mem::replace(&mut self.hovered, new);
        if old == new {
            return;
        }
        for (action, with) in self.crossed([Event::Leave, Event::Enter], old, new) {
            self.run(action, &with);
        }
        self.touched();
    }

    pub(super) fn pointer_up(&mut self, event: &InputEvent) {
        if let Some(drag) = self.scrolling.drag.take()
            && !drag.waits
        {
            self.snap_release(drag);
            self.pull_release(drag);
        }
        self.swipe_end();
        if self
            .dragging_slider
            .is_some_and(|(p, _)| p == event.pointer)
        {
            self.dragging_slider = None;
        }
        if let Some((pointer, control)) = self.dragging_field
            && pointer == event.pointer
        {
            self.dragging_field = None;
            if let Ok(elem) = u32::try_from(control)
                && let Some(state) = self.edit.get_mut(elem)
            {
                state.dragging = false;
            }
        }
        let own = |press: &Press| press.pointer == event.pointer;
        if !self.press.as_ref().is_some_and(own) {
            return;
        }
        self.happen_at(event.pos, Event::Up);
        let dragged = self.press.as_ref().filter(|press| press.far);
        self.happen_to(dragged.and_then(|press| press.on), Event::DragEnd);
        let Some(press) = self.press.take() else {
            return;
        };
        let on = self.hit(event.pos).map(|at| self.items[at].target);
        let (dx, dy) = (event.pos.0 - press.pos.0, event.pos.1 - press.pos.1);
        let long = event.time_ms.saturating_sub(press.time_ms);
        let before = self.last_tap.take();
        if on.is_none() && press.on.is_none() && dx.hypot(dy) < TAP_SLOP && long < TAP_MS {
            self.press_aside(event.pos);
        }
        if let Some(target) = on.filter(|_| on == press.on && dx.hypot(dy) < TAP_SLOP) {
            if long < TAP_MS {
                // The second of two is a double one only where something
                // listens for that: elsewhere two quick taps count twice.
                let double = before.is_some_and(|(ms, last)| {
                    event.time_ms.saturating_sub(ms) < DOUBLE_TAP_MS && last == target
                }) && self
                    .topmost(event.pos, |item| self.answers(item, Event::DoubleTap))
                    .is_some();
                if double {
                    self.select_word(event);
                    self.happen_at(event.pos, Event::DoubleTap);
                } else {
                    self.happen_at(event.pos, Event::Tap);
                    self.last_tap = Some((event.time_ms, target));
                }
            } else if !press.long
                && long >= LONG_PRESS_MS
                && (press.pointer == PointerId::MOUSE || !self.secondary(event.pos))
            {
                self.happen_at(event.pos, Event::LongPress);
            }
        }
        self.touched();
    }

    /// The moment the press that is held becomes a long one, if anything there
    /// waits for that.
    pub(super) fn long_press_at(&self) -> Option<u64> {
        let press = self.press.as_ref()?;
        let waits = press.on.is_some() && !press.far && !press.long;
        let heard = |item: &Item| {
            self.answers(item, Event::LongPress)
                || (press.pointer != PointerId::MOUSE && self.answers(item, Event::Context))
        };
        (waits && self.topmost(press.pos, heard).is_some())
            .then(|| press.clock_ms.saturating_add(LONG_PRESS_MS))
    }

    /// Tells of a press that has been held for long, while it still is.
    pub(super) fn hold(&mut self) {
        if self.long_press_at().is_none_or(|at| self.now_ms < at) {
            return;
        }
        if let Some(press) = &mut self.press {
            press.long = true;
            let at = press.pos;
            if press.pointer == PointerId::MOUSE || !self.secondary(at) {
                self.happen_at(at, Event::LongPress);
            }
        }
    }

    /// Picks the next button of the group `group`, or the one before, of those
    /// that take input.
    pub(super) fn radio_key(&mut self, group: usize, key: &str) {
        let forward = match key {
            "ArrowRight" | "ArrowDown" => true,
            "ArrowLeft" | "ArrowUp" => false,
            _ => return,
        };
        let one_of = |item: &Item| {
            matches!(item.kind, Use::Radio { group: of, .. } if of == group) && item.enabled
        };
        let (mut count, mut picked) = (0, None);
        for item in self.items.iter().filter(|item| one_of(item)) {
            if matches!(item.kind, Use::Radio { picked: true, .. }) {
                picked = Some(count);
            }
            count += 1;
        }
        let next = byard_core::controls::next_radio(picked, count, forward);
        let mut buttons = (0..self.items.len()).filter(|&at| one_of(&self.items[at]));
        if let Some(at) = next.and_then(|at| buttons.nth(at)) {
            self.happen(at, Event::Tap);
            self.touched();
        }
    }

    /// Move keyboard focus among the enabled members of the innermost group.
    pub(super) fn group_key(&mut self, key: &str) -> bool {
        let Some(here) = self.focus.and_then(|id| self.find(id)) else {
            return false;
        };
        let Some((group, _)) = self.items[here].group else {
            return false;
        };
        let next = match group {
            Group::Grid(grid) => self.next_cell(grid, here, key),
            _ => self.next_member(group, here, key),
        };
        let Some(at) = next else {
            return false;
        };
        self.give_focus(Some(self.items[at].target), true);
        if matches!(group, Group::Radios(_)) && here != at {
            self.happen(at, Event::Tap);
        }
        true
    }

    /// The one of `group` that `key` goes to from the item `here`, round from
    /// the last to the first. A menu goes along its own axis: the other one is
    /// for what it opens (RFC-0066).
    fn next_member(&self, group: Group, here: usize, key: &str) -> Option<usize> {
        let (across, down) = match group {
            Group::Menu(menu) => {
                let flat = self.scene.tree.items[menu].style.flow == Flow::Row;
                (flat, !flat)
            }
            _ => (true, true),
        };
        let forward = match key {
            "ArrowRight" if across => true,
            "ArrowDown" if down => true,
            "ArrowLeft" if across => false,
            "ArrowUp" if down => false,
            "Home" | "End" if !matches!(group, Group::Radios(_)) => key == "End",
            _ => return None,
        };
        let mut live = self.items.iter().enumerate().filter_map(|(at, item)| {
            let of = item.group.is_some_and(|(of, _)| of == group);
            (of && item.enabled && item.focusable).then_some(at)
        });
        let first = live.next()?;
        let last = live.next_back().unwrap_or(first);
        let mut between = std::iter::once(first).chain(live).chain([last]);
        match (key, forward) {
            ("Home", _) => Some(first),
            ("End", _) => Some(last),
            (_, true) => between.find(|&at| at > here).or(Some(first)),
            (_, false) => between.rev().find(|&at| at < here).or(Some(last)),
        }
    }

    /// The cell of the grid at `grid` in the tree that `key` goes to from the
    /// item `here`. The rows are its `row` elements, or those the columns of a
    /// layout `Grid` make when it has none.
    fn next_cell(&self, grid: usize, here: usize, key: &str) -> Option<usize> {
        let tree = &self.scene.tree;
        let of = |item: &Item| item.group.is_some_and(|(of, _)| of == Group::Grid(grid));
        let cells: Vec<usize> = (0..self.items.len())
            .filter(|&at| self.items[at].focusable && of(&self.items[at]))
            .collect();
        let mut rows = Vec::new();
        let mut at = grid + 1;
        while at < tree.items[grid].end {
            let role = tree.items[at].area.and_then(|area| tree.areas[area].role);
            if role == Some(AccessRole::Row) {
                rows.push(at);
            }
            // What the keyboard goes through on its own keeps its own rows.
            let apart = role.is_some_and(|role| Group::of(role, at).is_some());
            at = if apart { tree.items[at].end } else { at + 1 };
        }
        let shape = &tree.items[grid];
        let columns = if rows.is_empty() && shape.style.flow == Flow::Grid {
            parse_grid_template(tree.text(shape.label)).map_or(0, |tracks| tracks.len())
        } else {
            0
        };
        let row = |cell: usize| {
            cell.checked_div(columns).unwrap_or_else(|| {
                let place = self.items[cells[cell]].within.start;
                rows.partition_point(|&row| row < place)
            })
        };
        let enabled = |cell: usize| self.items[cells[cell]].enabled;
        let from = cells.iter().position(|&cell| cell == here)?;
        let next = byard_core::controls::next_cell(key, from, cells.len(), row, enabled)?;
        cells.get(next).copied()
    }

    /// Whether the currently focused element has an enabled `chord` handler.
    pub(super) fn has_chord_handler(&self) -> bool {
        let Some(index) = self.focus.and_then(|target| self.find(target)) else {
            return false;
        };
        let item = &self.items[index];
        item.enabled && self.action(item, Event::Chord).is_some()
    }

    /// Tells what has the keyboard of a key. Returns whether an enabled handler
    /// claimed the key.
    pub(super) fn tell_key(&mut self, what: Event, key: &str) -> bool {
        let Some(index) = self.focus.and_then(|target| self.find(target)) else {
            return false;
        };
        let item = &self.items[index];
        if let Some(action) = self.action(item, what).filter(|_| item.enabled) {
            let with = Details {
                key,
                ..Details::default()
            };
            self.run(action, &with);
            return true;
        }
        false
    }

    /// Presses what has the keyboard with `key`, once however long the key is
    /// held. Says whether that is what the key does there.
    pub(super) fn press_key(&mut self, key: &str) -> bool {
        if !matches!(key, " " | "Space" | "Spacebar" | "Enter") {
            return false;
        }
        let Some(at) = self.focus.and_then(|target| self.find(target)) else {
            return false;
        };
        let item = &self.items[at];
        if !item.keys.has(key) || !self.answers(item, Event::Tap) {
            return false;
        }
        if self.held.is_none() {
            // The action can start an exit. Tell the view about the held
            // key before rebuilding the now inert branch.
            let target = item.target;
            self.held = Some(target);
            self.touched();
            self.happen_to(Some(target), Event::Tap);
        }
        true
    }

    pub(super) fn release_key(&mut self, key: &str) {
        if matches!(key, " " | "Space" | "Spacebar" | "Enter") && self.held.take().is_some() {
            self.touched();
        }
    }

    /// Forgets what is not on screen any more.
    pub(super) fn forget_gone(&mut self) {
        let gone = |target: Option<Target>, usable: bool| {
            target.is_some_and(|target| {
                let mut same = self.items.iter().filter(|item| item.target == target);
                !same.any(|item| item.enabled || !usable)
            })
        };
        let control = |held: Option<(PointerId, usize)>| held.map(|(_, id)| Target::Control(id));
        let pressed = self.press.as_ref().and_then(|press| press.on);
        // A key stays down through the exit of the screen it activated.
        // An inert screen no longer registers targets but still paints them.
        let focus = gone(self.focus, true);
        let hovered = gone(self.hovered, false);
        let (pressed, field, slider) = (
            gone(pressed, false),
            gone(control(self.dragging_field), true),
            gone(control(self.dragging_slider), true),
        );
        if focus {
            self.focus = None;
            self.focus_visible = false;
            self.touch = self.touch_now();
            self.view.touched(self.touch);
            self.sync_focus_path();
            self.drop_unfocused_preedit();
            self.dirty = true;
        }
        if hovered {
            self.hovered = None;
        }
        if pressed && let Some(press) = &mut self.press {
            press.on = None;
        }
        if field {
            self.dragging_field = None;
        }
        if slider {
            self.dragging_slider = None;
        }
    }
}
