//! `Overlay`: what is drawn over the window and takes what the person does there.

use byard_core::access::walk::{Enter, Scope as Told};
use byard_core::access::{AccessFlags, AccessRole};
use byard_core::controls::overlay;
use byard_core::frame::{BoxInstance, Rect, Transform};

use super::paint::{Painter, Under};
use super::scene::{Kind, Tree};
use super::{Details, Event, Runtime, Target, View};

/// A layer over the window, which the container that comes next is.
#[derive(Clone, Copy, Debug)]
pub struct Overlay {
    /// Whether nothing under it can be used while it is there.
    pub modal: bool,
    /// Whether a press beside what is in it, or Escape, runs its `Dismiss`.
    pub outside: bool,
    /// What a modal one dims the page with, when it is not the theme's scrim.
    pub scrim: Option<[f32; 4]>,
}

/// What Tab goes around in.
#[derive(Clone, Copy)]
struct Scope {
    /// The layer it is, from one frame to the next.
    key: usize,
    /// The first of the items in it.
    first: usize,
}

/// What the layers of the last frame let through.
#[derive(Default)]
pub(super) struct Layers {
    /// The items that come before are under a modal one, where no press goes.
    pub floor: usize,
    pub obscured: bool,
    /// The items that come before are outside of what Tab goes around in.
    pub focus: usize,
    /// How many of what scrolls is under a modal one.
    pub scrollers: usize,
    /// What a press beside the content of the topmost modal one runs.
    aside: Option<usize>,
    /// Where that content is.
    keep: Vec<[f32; 4]>,
    /// What Escape runs, the topmost last.
    escapes: Vec<usize>,
    /// Light-dismiss entries for anchored overlay children: `(action, panel_rect, anchor_rect)`.
    light: Vec<(usize, [f32; 4], Option<[f32; 4]>)>,
    scopes: Vec<Scope>,
    pub autofocus: Vec<(usize, Target)>,
    autofocused: Vec<Target>,
    /// Whether the next dialog a reader is told of is the modal one.
    dialog: bool,
    /// The layer that is painted, one past its place in the tree, or the page.
    pub at: usize,
}

impl Layers {
    pub fn begin(&mut self) {
        self.obscured = self.floor != 0;
        (self.floor, self.focus, self.scrollers) = (0, 0, 0);
        self.aside = None;
        self.keep.clear();
        self.escapes.clear();
        self.light.clear();
        self.scopes.clear();
        self.autofocus.clear();
        self.dialog = false;
        self.at = 0;
    }

    /// Whether what is told now, as a `role`, is what the person has to answer.
    pub fn is_dialog(&mut self, role: AccessRole) -> bool {
        self.dialog
            && matches!(role, AccessRole::Dialog | AccessRole::Alert)
            && std::mem::take(&mut self.dialog)
    }
}

/// A scope that is there, and what had the keyboard before it, with what that was
/// in, the nearest first.
pub(super) struct Open {
    key: usize,
    before: Vec<Target>,
}

fn hidden_by_parent(tree: &Tree, at: usize) -> bool {
    tree.items[..at]
        .iter()
        .any(|item| item.end > at && item.area.is_some_and(|area| tree.areas[area].hidden))
}

fn panel_rect(tree: &Tree, child: usize) -> [f32; 4] {
    let mut rect = tree.items[child].rect;
    if let Some(extra) = tree.extra(child) {
        rect[0] += extra.anchor_shift[0];
        rect[1] += extra.anchor_shift[1];
    }
    rect
}

/// The role of the first element in the layer at `at` that says one.
fn first_role(tree: &Tree, at: usize) -> Option<AccessRole> {
    let end = tree.items.get(at)?.end;
    let mut next = at + 1;
    while next < end {
        let item = &tree.items[next];
        let extra = item.extra.map(|extra| &tree.extras[extra]);
        // What is in another layer, or on a screen, is not looked into.
        if extra.is_some_and(|extra| extra.overlay.is_some() || extra.turned.is_some()) {
            next = item.end;
            continue;
        }
        let role = item.area.and_then(|area| tree.areas[area].role);
        if role.is_some() && item.kind != Kind::Text {
            return role;
        }
        next += 1;
    }
    None
}

impl Painter<'_> {
    /// Paints the layer at `at` over what there is.
    pub(super) fn layer(&mut self, at: usize, (width, height): (f32, f32)) {
        let tree = self.tree;
        let item = &tree.items[at];
        if item.leaves != 0 && !self.inert {
            return self.leaving(|this| this.layer(at, (width, height)));
        }
        let Some(what) = item.extra.and_then(|extra| tree.extras[extra].overlay) else {
            return;
        };
        let area = item.area.map(|area| &tree.areas[area]);
        if let Some(frame) = self.frame.as_deref_mut() {
            frame.begin_layer();
        }
        self.layers.at = at + 1;
        let unseen = hidden_by_parent(tree, at);
        if unseen {
            self.walk.hide();
        }
        let role = first_role(tree, at);
        let asks = matches!(role, Some(AccessRole::Dialog | AccessRole::Menu));
        if (what.modal || asks) && !self.inert {
            self.layers.focus = self.items.len();
            if let Some(key) = area.and_then(|area| area.id) {
                let first = self.items.len();
                self.layers.scopes.push(Scope { key, first });
            }
        }
        let told = self.tell_layer(at, what.modal, role, (width, height));

        let fills = |at: usize| {
            let [_, _, w, h] = tree.items[at].rect;
            overlay::covers([w, h], [width, height])
        };
        let window = Rect::new(0.0, 0.0, width, height);
        if let Some(frame) = self.frame.as_deref_mut() {
            frame.begin_clip(window);
        }
        if what.modal && !self.inert {
            self.cursors.clear();
            self.layers.floor = self.items.len();
            self.layers.scrollers = self.scrolling.scrollers.len();
            self.edges.clear();
            let on = area.map_or(0..0, |area| area.on.start..area.on.end);
            let dismiss = |on: &&(Event, usize)| on.0 == Event::Dismiss;
            let dismiss = tree.handlers[on].iter().find(dismiss).map(|on| on.1);
            self.layers.aside = dismiss.filter(|_| what.outside);
            self.layers.escapes.extend(self.layers.aside);
            self.layers.keep.clear();
            let content = tree
                .flow(at)
                .filter(|&at| !fills(at))
                .map(|child| panel_rect(tree, child));
            self.layers.keep.extend(content);
        }
        if what.modal {
            let color = what.scrim.unwrap_or(self.look.scrim);
            // One that is written by hand is not drawn over.
            let own = what.scrim.is_none() && tree.flow(at).any(fills);
            if color[3] > 0.0
                && !own
                && let Some(frame) = self.frame.as_deref_mut()
            {
                let place = frame.instances().len();
                frame.push_instance(BoxInstance {
                    rect: [0.0, 0.0, width, height],
                    color,
                    ..BoxInstance::default()
                });
                // It fades with what it is under.
                let first = tree.flow(at).next().map(|at| &tree.items[at]);
                let opacity = first.map_or(1.0, |first| first.style.opacity.clamp(0.0, 1.0));
                if opacity < 1.0 {
                    frame.scale_instance_alpha(place, opacity);
                }
            }
        }
        let mut under = Under::window((width, height));
        under.through = area.is_some_and(|a| a.through);
        let receives = !under.through && !self.inert;
        let cursor = item.extra.and_then(|i| tree.extras[i].effects.cursor);
        if what.modal
            && receives
            && let Some(icon) = cursor
        {
            self.cursors.layer(under.parent, icon);
        }
        for child in tree.flow(at) {
            self.overlay_child(
                child,
                under,
                !what.modal && receives,
                cursor.unwrap_or_default(),
            );
        }
        if let Some(frame) = self.frame.as_deref_mut() {
            frame.end_clip();
        }
        self.untell(told);
        self.layers.dialog = false;
        if unseen {
            self.walk.unhide();
        }
    }

    /// Tells a reader of the layer at `at`: a modal one is a dialog, unless what is
    /// in it says it is.
    fn overlay_child(
        &mut self,
        child: usize,
        mut under: Under,
        receives: bool,
        cursor: byard_core::CursorIcon,
    ) {
        let tree = self.tree;
        let bounds = panel_rect(tree, child);
        let extra = tree.extra(child);
        if let Some(extra) = extra {
            under.anchor_shift = extra.anchor_shift;
            under.transform.translate = extra.anchor_shift;
            under.pressed = under.transform;
        }
        if receives {
            self.cursors.layer(bounds, cursor);
            if let Some(spec) = extra.and_then(|e| e.anchor_to)
                && let Some(action) = spec.dismiss
            {
                let anchor_rect = tree.items.iter().enumerate().rev().find_map(|(idx, item)| {
                    (tree.extra(idx)?.anchor_name == Some(spec.to)).then_some(item.rect)
                });
                self.layers.escapes.push(action);
                self.layers.light.push((action, bounds, anchor_rect));
            }
        }
        self.node(child, &under);
    }

    fn tell_layer(
        &mut self,
        at: usize,
        modal: bool,
        role: Option<AccessRole>,
        (width, height): (f32, f32),
    ) -> Told {
        let tree = self.tree;
        let area = tree.items[at].area.map(|area| &tree.areas[area]);
        if self.told().is_none() || self.walk.is_hidden() {
            return Told::default();
        }
        if area.is_some_and(|area| area.hidden) {
            return self.walk.enter_hidden();
        }
        let inside = matches!(role, Some(AccessRole::Dialog | AccessRole::Alert));
        self.layers.dialog = modal && inside;
        let node = (modal && !inside).then(|| {
            let (id, name) = (self.number(), self.name(area));
            let window = Rect::new(0.0, 0.0, width, height);
            let mut node = self.walk.leaf(AccessRole::Dialog, id, name, window);
            node.flags.insert(AccessFlags::MODAL);
            node
        });
        let how = Enter {
            apart: true,
            ..Enter::default()
        };
        let told = self
            .frame
            .as_deref_mut()
            .and_then(byard_core::frame::RenderFrame::access_mut);
        self.walk.enter(told, node, how)
    }
}

impl Under {
    /// What the elements directly in a window of `size` take from it.
    pub(super) fn window(size: (f32, f32)) -> Self {
        Self {
            transform: Transform::IDENTITY,
            pressed: Transform::IDENTITY,
            anchor_shift: [0.0; 2],
            shift: [0.0; 2],
            opacity: 1.0,
            parent: [0.0, 0.0, size.0, size.1],
            through: false,
            group: None,
            seen: None,
            scroller: None,
            turned: None,
        }
    }
}

impl<V: View> Runtime<V> {
    /// Modal scrims handle unclaimed releases.
    pub(super) fn press_aside(&mut self, at: (f32, f32)) {
        if !self
            .layers
            .keep
            .iter()
            .any(|rect| super::touch::holds(*rect, at))
            && let Some(action) = self.layers.aside
        {
            self.run(action, &Details::default());
        }
    }

    /// Dismiss every panel outside the press before routing the press itself.
    pub(super) fn dismiss_outside(&mut self, at: (f32, f32)) {
        let mut pending = std::mem::take(&mut self.layers.light);
        pending.retain(|(action, panel, anchor)| {
            if super::touch::holds(*panel, at) || anchor.is_some_and(|r| super::touch::holds(r, at))
            {
                return true;
            }
            self.run(*action, &Details::default());
            false
        });
        self.layers.light = pending;
    }

    /// Escape closes the topmost of the layers that can be, and says whether there
    /// was one.
    pub(super) fn escape(&mut self) -> bool {
        let action = self.layers.escapes.pop();
        if let Some(action) = action {
            self.run(action, &Details::default());
        }
        action.is_some()
    }

    /// What has the keyboard, and what it is in that can have it, the nearest first.
    fn around_focus(&self) -> Vec<Target> {
        let Some(at) = self.focus.and_then(|focus| self.find(focus)) else {
            return Vec::new();
        };
        let (layer, start) = (self.items[at].layer, self.items[at].within.start);
        self.items
            .iter()
            .rev()
            .filter(|item| {
                item.layer == layer
                    && item.within.contains(&start)
                    && item.focusable
                    && item.enabled
            })
            .map(|item| item.target)
            .collect()
    }

    /// Gives the keyboard to what is in a layer that has come and has to be
    /// answered, and back to what had it once that has gone (RFC-0066). Says whether
    /// that is still to be drawn.
    pub(super) fn settle_layers(&mut self) -> bool {
        if self.layers.scopes.is_empty()
            && self.open.is_empty()
            && self.layers.autofocus.is_empty()
            && self.layers.autofocused.is_empty()
        {
            return false;
        }
        let mut moved = false;
        let usable = |this: &Self, target: Target| {
            let item = this.find(target).map(|at| &this.items[at]);
            item.is_some_and(|item| item.focusable && item.enabled)
        };
        let scopes = std::mem::take(&mut self.layers.scopes);
        let (still, gone) = std::mem::take(&mut self.open)
            .into_iter()
            .partition::<Vec<_>, _>(|open| scopes.iter().any(|scope| scope.key == open.key));
        self.open = still;
        for open in gone.into_iter().rev() {
            // It is where the person has put it since.
            if self.focus.is_some_and(|focus| usable(self, focus)) {
                continue;
            }
            let back = open.before.into_iter().find(|&at| usable(self, at));
            self.move_focus(back);
            moved = true;
        }
        for scope in &scopes {
            if self.open.iter().any(|open| open.key == scope.key) {
                continue;
            }
            self.open.push(Open {
                key: scope.key,
                before: self.around_focus(),
            });
            let first = self
                .layers
                .autofocus
                .iter()
                .find(|(at, _)| *at >= scope.first)
                .map(|&(_, target)| target)
                .or_else(|| self.first_stop(scope.first));
            self.move_focus(first);
            moved = true;
        }
        // A request only applies on its first frame. Tab and pointer focus
        // must not be undone by later redraws of the same field.
        let start = scopes.last().map_or(0, |scope| scope.first);
        let held = self
            .focus
            .and_then(|target| self.find(target))
            .is_some_and(|at| at >= start);
        let request = self
            .layers
            .autofocus
            .iter()
            .find(|(at, target)| *at >= start && !self.layers.autofocused.contains(target))
            .map(|&(_, target)| target);
        self.layers.autofocused.clear();
        self.layers
            .autofocused
            .extend(self.layers.autofocus.iter().map(|&(_, target)| target));
        if !held && let Some(target) = request {
            self.move_focus(Some(target));
            moved = true;
        }
        moved
    }

    fn move_focus(&mut self, to: Option<Target>) {
        self.give_focus(to, self.by_key);
        if let Some(to) = to {
            self.show_focus(to);
        }
    }
}
