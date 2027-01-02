//! Building the accessibility tree during the paint walk (RFC-0042).
//!
//! The paint walk already visits every element with its resolved rect, its
//! composed transform and the router state its handlers just registered, which
//! is everything a node needs. So the tree is built *by* the walk, behind one
//! flag, rather than by a second traversal that would have to reproduce the
//! walk's expansion of `when` and `for`, its windowed lists, its navigation
//! screens and its overlays, and keep doing so.
//!
//! **Nothing here runs unless the frame asked.** [`Interpreter::access_begin`]
//! reads the frame's flag once; every other entry point starts with the same
//! plain `bool` and returns. The scratch state is `Vec`s that stay empty (and
//! so unallocated) until a frame with a tree first pushes into them.
//!
//! What the walk does not visit is not in the tree, so while a tree is wanted
//! it visits what a `ScrollView` has scrolled out of view too (see
//! `reach`): a reader moves through content, not through pixels.

use super::animation::AnimSlot;
use super::layout::Pools;
use super::text_field::dots_for;
use crate::Symbol;
use byard_core::access::{
    AccessActions, AccessFlags, AccessForeign, AccessId, AccessLive, AccessNode, AccessPosition,
    AccessRole, AccessSelection, AccessText, AccessValue, Declared, NativeAccessible,
};
use byard_core::frame::{Rect as FrameRect, RenderFrame, Transform};
use byard_core::render::Layout;

pub(super) use byard_core::access::walk::Scope;
use byard_core::access::walk::{Enter, Walk};

use super::{Attr, Interpreter, RenderNode, SignalId, Value};

use crate::interp::env::Captured;
use crate::interp::events::EventKind as RouterKind;
use crate::interp::intrinsics::Rect;

/// The per-frame bookkeeping of a tree being built.
#[derive(Default)]
pub(super) struct AccessScratch {
    /// Whether the frame being walked is building a tree.
    pub(super) on: bool,
    /// What encloses the walk.
    walk: Walk,
    /// The overlays written inside an `a11y_hidden` element, by node and
    /// instance: they are painted after the walk, away from that element.
    hidden_overlays: Vec<(usize, AnimSlot)>,
    /// The radio buttons of the frame: each one's place among the nodes and
    /// the `var` it is bound to.
    radios: Vec<(usize, SignalId)>,
    /// A modal overlay whose content is its own dialog gives no node of its
    /// own: the dialog it holds is the modal one (RFC-0066).
    pub(super) modal_pending: bool,
    /// The nodes a native or platform view described, by id: an assistive
    /// technology's action names one and reaches the view that owns it.
    pub(super) foreign: Vec<(AccessId, AccessForeign)>,
    /// The next id a view-described node gets, in the high range elements
    /// never use.
    next_foreign: u32,
}

/// The bit that tells a view-described node's id from an element's: elements
/// are indices of the lowered tree, far below it. A radio group's synthetic id
/// takes the bit above it (`radios::GROUP_ID`), so the two cannot meet.
pub(super) const FOREIGN_NODE: u32 = 1 << 30;

impl AccessScratch {
    /// Takes what is walked until [`unhide`](Self::unhide) out of the tree
    /// (RFC-0066 §3: what is leaving is not in it).
    pub(super) fn hide(&mut self) {
        self.walk.hide();
    }

    /// Whether `overlay`, as the instance `slot`, was written inside an
    /// element that is hidden.
    pub(super) fn hides_overlay(&self, overlay: &RenderNode, slot: AnimSlot) -> bool {
        self.hidden_overlays.contains(&(overlay_key(overlay), slot))
    }

    /// Ends a [`hide`](Self::hide).
    pub(super) fn unhide(&mut self) {
        self.walk.unhide();
    }
}

/// What tells one `Overlay` node from another within a frame.
pub(super) fn overlay_key(overlay: &RenderNode) -> usize {
    std::ptr::from_ref(overlay) as usize
}

/// Everything about a box the walk knows when it reaches it.
pub(super) struct BoxFacts<'a> {
    /// The intrinsic's name.
    pub name: &'a str,
    /// The attributes as written.
    pub attrs: &'a [Attr],
    /// The attributes with the active state blocks applied.
    pub paint_attrs: &'a [Attr],
    /// The `var` a value widget is bound to.
    pub bound_sig: Option<SignalId>,
    /// Whether the element has a tap handler of its own.
    pub tapped: bool,
    /// The element's index in the lowered tree.
    pub elem: Option<u32>,
    /// Where layout put it.
    pub rect: Rect,
    /// The atlas node, for the `ScrollView`'s content size.
    pub atlas_node: byard_core::atlas::layout::AtlasNodeId,
    /// The transform its subtree is painted under.
    pub transform: Transform,
}

/// The role an intrinsic has, or `None` for a layout container, which is
/// flattened away (RFC-0042 §2).
///
/// An element that has a tap handler of its own is a button whatever it is
/// called: it is something the user can press, and a screen reader that could
/// not say so would hide it.
fn role_of(name: &str, tapped: bool) -> Option<AccessRole> {
    match name {
        "Button" => Some(AccessRole::Button),
        "TextField" | "CodeEditor" => Some(AccessRole::TextInput),
        "Toggle" => Some(AccessRole::Switch),
        "Checkbox" => Some(AccessRole::CheckBox),
        "RadioButton" => Some(AccessRole::RadioButton),
        "Slider" => Some(AccessRole::Slider),
        "ScrollView" => Some(AccessRole::ScrollView),
        _ => tapped.then_some(AccessRole::Button),
    }
}

/// A layout rect as it is painted: through the transform, in viewport space.
fn bounds(rect: Rect, t: &Transform) -> FrameRect {
    t.bounds_of(FrameRect::new(rect.x, rect.y, rect.w, rect.h))
}

impl Interpreter {
    /// How much room the interpreter's accessibility scratch holds, in
    /// elements. Zero until a frame has asked for a tree: what "a frame with
    /// the flag off allocates nothing extra" is asserted against.
    #[must_use]
    pub fn access_scratch_capacity(&self) -> usize {
        let scratch = &self.access;
        scratch.walk.capacity()
            + scratch.hidden_overlays.capacity()
            + scratch.radios.capacity()
            + scratch.foreign.capacity()
    }

    /// Starts a frame's tree if the frame asked for one (RFC-0042 §1).
    pub(super) fn access_begin(&mut self, frame: &mut RenderFrame) {
        self.access.on = frame.access_wanted();
        if !self.access.on {
            return;
        }
        frame.begin_access();
        let scratch = &mut self.access;
        scratch.walk.begin();
        scratch.hidden_overlays.clear();
        scratch.radios.clear();
        scratch.foreign.clear();
        scratch.next_foreign = 0;
    }

    /// Notes which overlays of the frame are written inside an `a11y_hidden`
    /// element. An overlay floats over the window, so the walk is nowhere near
    /// that element when it paints it, and the element may not even be painted:
    /// it can be scrolled out of sight while its overlay is up.
    pub(super) fn access_note_hidden_overlays<'a>(
        &mut self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
    ) {
        let mut found = std::mem::take(&mut self.access.hidden_overlays);
        self.overlays_under_hidden(nodes, pools, self.anim_slot, false, &mut found);
        self.access.hidden_overlays = found;
    }

    /// Appends to `out` the overlays among `nodes`, expanded under `slot`, that
    /// are `a11y_hidden` themselves or are written inside an element that is;
    /// `under` says the nodes already are (RFC-0042 §3).
    pub(super) fn overlays_under_hidden<'a>(
        &mut self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
        slot: AnimSlot,
        under: bool,
        out: &mut Vec<(usize, AnimSlot)>,
    ) {
        for concrete in self.expand_concrete_in(nodes, pools, slot) {
            match concrete.node {
                RenderNode::Overlay {
                    attrs,
                    env_snapshot,
                    children,
                    ..
                } => {
                    let hidden = under || self.written_hidden(attrs, env_snapshot.as_ref());
                    if hidden {
                        out.push((overlay_key(concrete.node), concrete.slot));
                    }
                    self.overlays_under_hidden(children, pools, concrete.slot, hidden, out);
                }
                RenderNode::Box {
                    attrs,
                    env_snapshot,
                    children,
                    ..
                } => {
                    let hidden = under || self.written_hidden(attrs, env_snapshot.as_ref());
                    self.overlays_under_hidden(children, pools, concrete.slot, hidden, out);
                }
                RenderNode::Nav { pool, .. } => {
                    let Some(p) = pools.navs.get(*pool) else {
                        continue;
                    };
                    let hidden = under || self.written_hidden(&p.attrs, None);
                    for screen in &p.live {
                        let screen = &p.entries[screen.entry].nodes;
                        self.overlays_under_hidden(screen, pools, concrete.slot, hidden, out);
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether `a11y_hidden: true` is among `attrs`, read in the names they were
    /// written among.
    fn written_hidden(&mut self, attrs: &[Attr], env_snapshot: Option<&Captured>) -> bool {
        let env_base = self.env.len();
        self.env.restore(env_snapshot);
        let hidden = self.eval_bool_prop(attrs, "a11y_hidden") == Some(true);
        self.env.truncate(env_base);
        hidden
    }

    /// Finishes a frame's tree: records which node has focus.
    pub(super) fn access_end(&mut self, frame: &mut RenderFrame) {
        if !std::mem::take(&mut self.access.on) {
            return;
        }
        let focused = self.router.focused().map(AccessId);
        if let Some(tree) = frame.access_mut() {
            byard_core::access::radios::group(tree, &self.access.radios);
            tree.focus = focused.filter(|id| tree.node(*id).is_some());
        }
    }

    /// Enters a box: opens the node its role gives it, if it has one, and a
    /// layout container for the "label beside it" rule.
    pub(super) fn access_enter_box(&mut self, frame: &mut RenderFrame, b: &BoxFacts<'_>) -> Scope {
        if !self.access.on || self.access.walk.is_hidden() {
            return Scope::default();
        }
        if self.eval_bool_prop(b.attrs, "a11y_hidden") == Some(true) {
            return self.access.walk.enter_hidden();
        }
        // A role the author wrote replaces the one the element would have,
        // and gives a layout container one (RFC-0052 §1).
        let base = role_of(b.name, b.tapped);
        let declared = self.declared_role(b.attrs);
        let node = match (b.elem, declared.or(base)) {
            (Some(elem), Some(role)) => Some(self.box_node(role, base, elem, b)),
            _ => None,
        };
        let scroller = node
            .as_ref()
            .is_some_and(|n| n.role == AccessRole::ScrollView)
            && {
                let (x, y) = self.resolve_offset_sigs(b.attrs);
                x.is_some() || y.is_some()
            };
        // RFC-0018: the buttons bound to one `var` are one group.
        let radio = b
            .bound_sig
            .filter(|_| base == Some(AccessRole::RadioButton) && node.is_some());
        if let (Some(sig), Some(tree)) = (radio, frame.access()) {
            self.access.radios.push((tree.nodes.len(), sig));
        }
        let row = b.name == "Row";
        self.open_scope(
            frame,
            node,
            Enter {
                row,
                scroller,
                apart: false,
            },
        )
    }

    /// Leaves what [`access_enter_box`](Self::access_enter_box) (or another
    /// `access_enter_*`) opened.
    pub(super) fn access_leave(&mut self, frame: &mut RenderFrame, scope: Scope) {
        self.access.walk.leave(frame.access_mut(), scope);
    }

    /// Records a `Text`: as a word of its control's name when it is inside a
    /// button, otherwise as a label of its own.
    pub(super) fn access_text(
        &mut self,
        frame: &mut RenderFrame,
        attrs: &[Attr],
        elem: Option<u32>,
        text: &str,
        rect: Rect,
        transform: &Transform,
    ) {
        if !self.access.on || self.access.walk.is_hidden() || text.is_empty() {
            return;
        }
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            return;
        }
        if self.access.walk.takes_text(text) {
            return;
        }
        let Some(elem) = elem else { return };
        let name = self.access_label(attrs).unwrap_or_else(|| text.to_string());
        let role = self.declared_role(attrs).unwrap_or(AccessRole::Label);
        let mut node = self.leaf(role, elem, Some(name), bounds(rect, transform));
        self.apply_declared(&mut node, attrs, false);
        self.push_leaf(frame, node);
    }

    /// Records an `Image`, a `VectorIcon` or a `Canvas`. The first two are
    /// images whatever they carry; a `Canvas` draws shapes and only has a
    /// place in the tree when the author named it.
    pub(super) fn access_image(
        &mut self,
        frame: &mut RenderFrame,
        attrs: &[Attr],
        elem: Option<u32>,
        rect: Rect,
        transform: &Transform,
        is_canvas: bool,
    ) {
        if !self.access.on || self.access.walk.is_hidden() {
            return;
        }
        let Some(elem) = elem else { return };
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            return;
        }
        let name = self.access_label(attrs);
        if is_canvas && name.is_none() {
            return;
        }
        let role = self.declared_role(attrs).unwrap_or(AccessRole::Image);
        let mut node = self.leaf(role, elem, name, bounds(rect, transform));
        self.apply_declared(&mut node, attrs, false);
        self.push_leaf(frame, node);
    }

    /// Records a native view (RFC-0039) with the role its catalog entry
    /// declares, a group unless it says otherwise, and whatever the view
    /// itself describes with [`NativeView::accessibility`] (RFC-0069 §8).
    ///
    /// [`NativeView::accessibility`]: byard_core::render::NativeView::accessibility
    #[allow(
        clippy::too_many_arguments,
        reason = "the walk hands each fact it has; a struct of them would name them twice"
    )]
    pub(super) fn access_native(
        &mut self,
        frame: &mut RenderFrame,
        name: &str,
        attrs: &[Attr],
        elem: Option<u32>,
        rect: Rect,
        transform: &Transform,
        slot: usize,
    ) {
        if !self.access.on || self.access.walk.is_hidden() {
            return;
        }
        let Some(elem) = elem else { return };
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            return;
        }
        let layout = Layout::new([rect.x, rect.y, rect.w, rect.h]);
        let described = self
            .native_views
            .get_mut(slot)
            .and_then(Option::as_mut)
            .and_then(|entry| entry.view.accessibility(layout));
        let declared = self.declared_role(attrs);
        let label = self.access_label(attrs);
        let role = match &described {
            Some(description) if declared.is_none() => description.role(),
            _ => declared
                .or_else(|| byard_core::render::registry::access_role(name))
                .unwrap_or(AccessRole::Group),
        };
        let mut node = self.leaf(role, elem, label, bounds(rect, transform));
        let slot = u32::try_from(slot).unwrap_or(u32::MAX);
        if let Some(description) = &described {
            if node.name.is_none() {
                node.name = description.name().map(str::to_string);
            }
            if node.description.is_none() {
                node.description = description.description().map(str::to_string);
            }
            if node.value.is_none() {
                node.value = description.value().cloned();
            }
            node.flags.insert(description.flags());
            node.actions.insert(description.actions());
            node.foreign = Some(AccessForeign::Native(slot));
        }
        self.add_interaction(&mut node, elem);
        self.apply_declared(&mut node, attrs, false);
        let id = node.id;
        self.push_leaf(frame, node);
        if let Some(description) = described {
            self.access.foreign.push((id, AccessForeign::Native(slot)));
            // The view's children are not elements beside the view in a `Row`:
            // a container of their own keeps the "label beside it" rule from
            // taking one for a control's label.
            let inside = self.open_scope(frame, None, Enter::default());
            self.push_native_children(frame, id, &description, slot, transform);
            self.access.walk.leave(frame.access_mut(), inside);
        }
    }

    /// Appends the children of a native view's description under `parent`,
    /// each with an id of its own in the reserved range (RFC-0069 §8).
    fn push_native_children(
        &mut self,
        frame: &mut RenderFrame,
        parent: AccessId,
        description: &NativeAccessible,
        slot: u32,
        transform: &Transform,
    ) {
        for child in description.children() {
            let id = AccessId(FOREIGN_NODE | self.access.next_foreign);
            self.access.next_foreign = self.access.next_foreign.wrapping_add(1);
            let rect = child.bounds;
            let node = AccessNode {
                id,
                parent: Some(parent),
                role: child.node.role(),
                name: child.node.name().map(str::to_string),
                description: child.node.description().map(str::to_string),
                value: child.node.value().cloned(),
                text: None,
                bounds: bounds(
                    Rect::new(rect.x, rect.y, rect.width, rect.height),
                    transform,
                ),
                flags: child.node.flags(),
                actions: child.node.actions(),
                live: AccessLive::Off,
                described_by: None,
                position: AccessPosition::default(),
                foreign: Some(AccessForeign::Native(slot)),
            };
            let _ = self.push_node(frame, node);
            self.access.foreign.push((id, AccessForeign::Native(slot)));
            self.push_native_children(frame, id, &child.node, slot, transform);
        }
    }

    /// Records a platform view (RFC-0069 §3, §8, §11): a node where the OS
    /// view sits, so a reader meets it in Byard's order between what is
    /// before and after it. Its own accessibility tree stays the OS view's.
    ///
    /// The role is what its attributes declare, a group unless they say
    /// otherwise. Unlabelled, its name is where it is: the placeholder's
    /// `platform view Name "anchor"`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn access_platform(
        &mut self,
        frame: &mut RenderFrame,
        name: &str,
        attrs: &[Attr],
        anchor: Option<Symbol>,
        elem: Option<u32>,
        rect: Rect,
        transform: &Transform,
        view: byard_core::render::PlatformViewId,
    ) {
        if !self.access.on || self.access.walk.is_hidden() {
            return;
        }
        let Some(elem) = elem else { return };
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            return;
        }
        let role = self.declared_role(attrs).unwrap_or(AccessRole::Group);
        let label = self.access_label(attrs).unwrap_or_else(|| match anchor {
            Some(anchor) => format!("platform view {name} \"{}\"", anchor.as_str()),
            None => format!("platform view {name}"),
        });
        let mut node = self.leaf(role, elem, Some(label), bounds(rect, transform));
        node.foreign = Some(AccessForeign::Platform(view));
        if self.router.is_focus_target(elem) {
            node.flags.insert(AccessFlags::FOCUSABLE);
            if !self.router.is_disabled(elem) {
                node.actions.insert(AccessActions::FOCUS);
            }
        }
        if self.router.is_focused(elem) {
            node.flags.insert(AccessFlags::FOCUSED);
        }
        self.apply_declared(&mut node, attrs, false);
        let id = node.id;
        self.push_leaf(frame, node);
        self.access
            .foreign
            .push((id, AccessForeign::Platform(view)));
    }

    /// Enters a navigation container. A `NavHost` is a tab list whose tabs are
    /// the screens alive; a stack has no node of its own.
    pub(super) fn access_enter_nav(
        &mut self,
        frame: &mut RenderFrame,
        host: bool,
        attrs: &[Attr],
        elem: Option<u32>,
        rect: Rect,
        transform: &Transform,
    ) -> Scope {
        if !self.access.on || self.access.walk.is_hidden() {
            return Scope::default();
        }
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            return self.access.walk.enter_hidden();
        }
        if !host {
            return Scope::default();
        }
        let node = elem.map(|elem| {
            let label = self.access_label(attrs);
            self.leaf(AccessRole::TabList, elem, label, bounds(rect, transform))
        });
        let how = Enter {
            apart: true,
            ..Enter::default()
        };
        self.open_scope(frame, node, how)
    }

    /// Enters one screen of a `NavHost` as a tab: named for the tab it is,
    /// selected when it is the one the navigation state names.
    pub(super) fn access_enter_tab(
        &mut self,
        frame: &mut RenderFrame,
        name: &str,
        selected: bool,
        elem: Option<u32>,
        rect: Rect,
        transform: &Transform,
    ) -> Scope {
        if !self.access.on || self.access.walk.is_hidden() {
            return Scope::default();
        }
        let node = elem.map(|elem| {
            let mut node = self.leaf(
                AccessRole::Tab,
                elem,
                Some(name.to_string()),
                bounds(rect, transform),
            );
            if selected {
                node.flags.insert(AccessFlags::SELECTED);
            }
            node
        });
        let how = Enter {
            apart: true,
            ..Enter::default()
        };
        self.open_scope(frame, node, how)
    }

    /// Enters an `Overlay`: a dialog when it is modal, and otherwise no node
    /// at all, its content simply joining the tree where it floats.
    pub(super) fn access_enter_overlay(
        &mut self,
        frame: &mut RenderFrame,
        attrs: &[Attr],
        modal: bool,
        inner: Option<AccessRole>,
        elem: Option<u32>,
        viewport: Rect,
    ) -> Scope {
        if !self.access.on || self.access.walk.is_hidden() {
            return Scope::default();
        }
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            return self.access.walk.enter_hidden();
        }
        // A dialog or an alert inside says what it is, and carries the flag.
        self.access.modal_pending =
            modal && matches!(inner, Some(AccessRole::Dialog | AccessRole::Alert));
        let node = elem
            .filter(|_| modal && !self.access.modal_pending)
            .map(|elem| {
                let label = self.access_label(attrs);
                let mut node = self.leaf(
                    AccessRole::Dialog,
                    elem,
                    label,
                    bounds(viewport, &Transform::IDENTITY),
                );
                node.flags.insert(AccessFlags::MODAL);
                node
            });
        let how = Enter {
            apart: true,
            ..Enter::default()
        };
        self.open_scope(frame, node, how)
    }

    // ── internals ───────────────────────────────────────────────────────

    /// The `a11y_label:` an element carries, if it says anything.
    fn access_label(&mut self, attrs: &[Attr]) -> Option<String> {
        self.eval_str_prop(attrs, "a11y_label")
            .filter(|s| !s.is_empty())
    }

    /// A node with no value, state or action yet.
    fn leaf(
        &self,
        role: AccessRole,
        elem: u32,
        name: Option<String>,
        bounds: FrameRect,
    ) -> AccessNode {
        self.access.walk.leaf(role, AccessId(elem), name, bounds)
    }

    /// Pushes a node that encloses nothing the walk will visit.
    fn push_leaf(&mut self, frame: &mut RenderFrame, node: AccessNode) {
        let _ = self.push_node(frame, node);
    }

    /// Appends `node` to the tree under the innermost open node.
    fn push_node(&mut self, frame: &mut RenderFrame, node: AccessNode) -> Option<usize> {
        Some(self.access.walk.push(frame.access_mut()?, node))
    }

    /// Opens a scope: the node (if any) and a container around the walk of
    /// its children.
    fn open_scope(
        &mut self,
        frame: &mut RenderFrame,
        node: Option<AccessNode>,
        how: Enter,
    ) -> Scope {
        self.access.walk.enter(frame.access_mut(), node, how)
    }

    /// What a control the router has handlers for lets an assistive technology
    /// do, and the state the router holds for it.
    fn add_interaction(&self, node: &mut AccessNode, elem: u32) {
        let disabled = self.router.is_disabled(elem);
        if disabled {
            node.flags.insert(AccessFlags::DISABLED);
        }
        if self.router.is_focused(elem) {
            node.flags.insert(AccessFlags::FOCUSED);
        }
        if self.router.is_focus_target(elem) {
            node.flags.insert(AccessFlags::FOCUSABLE);
            if !disabled {
                node.actions.insert(AccessActions::FOCUS);
            }
        }
        if disabled {
            return;
        }
        if self.router.has_handler(elem, RouterKind::Tap) {
            node.actions.insert(AccessActions::PRESS);
        }
        if self.router.has_handler(elem, RouterKind::Change) {
            if matches!(
                node.role,
                AccessRole::TextInput | AccessRole::Slider | AccessRole::SpinButton
            ) {
                node.actions.insert(AccessActions::SET_VALUE);
            }
            if matches!(node.role, AccessRole::Slider | AccessRole::SpinButton) {
                node.actions.insert(AccessActions::INCREMENT);
                node.actions.insert(AccessActions::DECREMENT);
            }
        }
        // RFC-0067: a spin button with no `change` is stepped by its own Up
        // and Down keys, which a reader's Increment and Decrement send.
        if node.role == AccessRole::SpinButton
            && !node.actions.contains(AccessActions::SET_VALUE)
            && self.router.is_focus_target(elem)
            && self.router.has_handler(elem, RouterKind::KeyDown)
        {
            node.actions.insert(AccessActions::INCREMENT);
            node.actions.insert(AccessActions::DECREMENT);
        }
    }

    /// The node a box with a role becomes: its name, value, state and what
    /// can be done to it (RFC-0042 §2, §3).
    ///
    /// `base` is the role the element has by being what it is; `role` is what
    /// it is called, which differs when the author wrote `a11y_role:`. The
    /// value and state a built-in control reads from its `var` follow `base`.
    fn box_node(
        &mut self,
        role: AccessRole,
        base: Option<AccessRole>,
        elem: u32,
        b: &BoxFacts<'_>,
    ) -> AccessNode {
        let label = self.access_label(b.attrs);
        let mut node = self.leaf(role, elem, label, bounds(b.rect, &b.transform));
        let peek = |this: &Self| b.bound_sig.map(|s| this.ctx.peek_signal(s));
        match base.unwrap_or(role) {
            AccessRole::TextInput => {
                let placeholder = self
                    .eval_str_prop(b.paint_attrs, "placeholder")
                    .filter(|p| !p.is_empty());
                let text = match peek(self) {
                    Some(Value::Str(t)) => t,
                    _ => String::new(),
                };
                // A reader says how many characters a secret has, not which.
                let secret = b.name == "TextField" && self.is_secret(b.paint_attrs);
                node.value = Some(AccessValue::Text(if secret {
                    node.flags.insert(AccessFlags::SECRET);
                    dots_for(&text).into_owned()
                } else {
                    text
                }));
                if self.field_lines(b.paint_attrs) != super::text_field::FieldLines::Single {
                    node.flags.insert(AccessFlags::MULTILINE);
                }
                // The placeholder names the field when nothing else does, and
                // is a description when something does.
                if node.name.is_none() {
                    node.name = placeholder;
                } else if placeholder != node.name {
                    node.description = placeholder;
                }
            }
            AccessRole::Switch => {
                let on = matches!(peek(self), Some(Value::Bool(true)));
                node.value = Some(AccessValue::Toggled(on));
            }
            AccessRole::CheckBox => {
                if matches!(peek(self), Some(Value::Bool(true))) {
                    node.flags.insert(AccessFlags::CHECKED);
                }
                if self.eval_bool_prop(b.paint_attrs, "indeterminate") == Some(true) {
                    node.flags.insert(AccessFlags::MIXED);
                }
            }
            AccessRole::RadioButton => {
                let mine = self
                    .eval_str_prop(b.paint_attrs, "value")
                    .unwrap_or_default();
                if matches!(peek(self), Some(Value::Str(v)) if v == mine) {
                    node.flags.insert(AccessFlags::CHECKED);
                }
            }
            AccessRole::Slider => {
                let min = self.eval_float_prop(b.paint_attrs, "min").unwrap_or(0.0);
                let max = self.eval_float_prop(b.paint_attrs, "max").unwrap_or(1.0);
                let step = self.slider_step(b.paint_attrs, b.bound_sig);
                let value = match peek(self) {
                    Some(Value::Float(f)) => f,
                    #[allow(clippy::cast_precision_loss)]
                    Some(Value::Int(n)) => n as f64,
                    _ => min,
                };
                node.value = Some(AccessValue::Number {
                    value,
                    min,
                    max,
                    step,
                });
            }
            AccessRole::ScrollView => {
                let (x, y) = self.resolve_axis_pair(b.attrs, "offset", (0.0, 0.0));
                let (cw, ch) = self
                    .atlas
                    .content_size(b.atlas_node)
                    .ok()
                    .flatten()
                    .unwrap_or((b.rect.w, b.rect.h));
                node.value =
                    Some(self.scroll_access(b.attrs, (x, y), (cw, ch), (b.rect.w, b.rect.h)));
            }
            _ => {}
        }
        if role != AccessRole::ScrollView {
            self.add_interaction(&mut node, elem);
        }
        self.apply_declared(&mut node, b.attrs, role_of(b.name, false).is_some());
        // The text a reader walks is the field's own; one the program put
        // another value on has none to walk.
        if let (true, Some(AccessValue::Text(value))) = (b.name == "TextField", &node.value) {
            if !node.flags.contains(AccessFlags::SECRET)
                && self.eval_str_prop(b.attrs, "a11y_value").is_none()
            {
                let value = value.clone();
                node.text = Some(self.field_text(b, elem, &value));
                if node.actions.contains(AccessActions::SET_VALUE) {
                    node.actions.insert(AccessActions::SET_SELECTION);
                }
            }
        }
        node
    }

    /// The text of a `TextField` in the visual lines it is drawn in, with the
    /// caret and the selection of one that has had them.
    fn field_text(&mut self, b: &BoxFacts<'_>, elem: u32, value: &str) -> AccessText {
        let starts: Vec<usize> =
            if self.field_lines(b.paint_attrs) == super::text_field::FieldLines::Single {
                vec![0]
            } else {
                let size = self.field_font_size(b.paint_attrs);
                let face = self.field_face(b.paint_attrs);
                let family = self.resolve_family(b.paint_attrs);
                let (pad_x, _, _) = self.field_pads(b.paint_attrs);
                let width = (b.rect.w - pad_x * 2.0).max(1.0);
                self.text_measurer
                    .borrow_mut()
                    .get_or_insert_with(byard_core::text::TextMeasurer::new)
                    .wrap_lines(value, size, width, face, family.as_deref())
                    .into_iter()
                    .map(|(start, _)| start)
                    .collect()
            };
        let mut text = AccessText {
            runs: crate::interp::edit::access_runs(value, &starts),
            selection: None,
        };
        let ends = self.edit.borrow().get(elem).map(|s| s.ends_in(value));
        text.selection = ends.map(|(anchor, caret)| AccessSelection {
            anchor: text.point(anchor),
            focus: text.point(caret),
        });
        text
    }

    /// What the author wrote about the element for a reader (RFC-0052 §1):
    /// `a11y_value`, `a11y_checked`, `a11y_mixed`, `a11y_selected`,
    /// `a11y_expanded` and `a11y_disabled`, laid over what the element's own
    /// kind already said.
    ///
    /// `built_in` is whether the element is a control that reports its own
    /// state; a switch it names has no state of its own to default to, so an
    /// author's switch with no `a11y_checked` is off.
    fn apply_declared(&mut self, node: &mut AccessNode, attrs: &[Attr], built_in: bool) {
        if self.access.modal_pending && matches!(node.role, AccessRole::Dialog | AccessRole::Alert)
        {
            self.access.modal_pending = false;
            node.flags.insert(AccessFlags::MODAL);
        }
        let is = |this: &mut Self, name| this.eval_bool_prop(attrs, name);
        let live = Self::enum_prop(attrs, "a11y_live").map(|word| match word {
            "polite" => AccessLive::Polite,
            "assertive" => AccessLive::Assertive,
            _ => AccessLive::Off,
        });
        let said = Declared {
            description: self.eval_str_prop(attrs, "a11y_description"),
            value: self.eval_str_prop(attrs, "a11y_value"),
            checked: is(self, "a11y_checked"),
            mixed: is(self, "a11y_mixed") == Some(true),
            selected: is(self, "a11y_selected") == Some(true),
            expanded: is(self, "a11y_expanded"),
            disabled: is(self, "a11y_disabled") == Some(true),
            live,
            range: ["a11y_value_min", "a11y_value_max", "a11y_value_step"]
                .map(|end| self.eval_float_prop(attrs, end)),
            position: AccessPosition::from_i64(
                [
                    "a11y_set_size",
                    "a11y_pos_in_set",
                    "a11y_level",
                    "a11y_row_count",
                    "a11y_col_count",
                    "a11y_row_index",
                    "a11y_col_index",
                ]
                .map(|name| self.eval_int_prop(attrs, name)),
            ),
        };
        node.declare(said, built_in);
        if attrs.iter().any(|a| a.name.as_str() == "a11y_described_by")
            && let Some(uid) = self.element_ref(attrs, "a11y_described_by")
        {
            node.described_by = self
                .prev_elem_uids
                .iter()
                .find(|(_, u)| *u == uid)
                .map(|(index, _)| AccessId(*index));
        }
    }
}
