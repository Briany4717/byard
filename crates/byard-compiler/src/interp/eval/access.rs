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
    AccessActions, AccessFlags, AccessForeign, AccessId, AccessLive, AccessNode, AccessRole,
    AccessSelection, AccessText, AccessValue, NativeAccessible,
};
use byard_core::frame::{Rect as FrameRect, RenderFrame, Transform};
use byard_core::render::Layout;

use super::{Attr, Interpreter, RenderNode, SignalId, Value};

use crate::interp::env::Captured;
use crate::interp::events::EventKind as RouterKind;
use crate::interp::intrinsics::Rect;

/// The per-frame bookkeeping of a tree being built.
#[derive(Default)]
pub(super) struct AccessScratch {
    /// Whether the frame being walked is building a tree.
    pub(super) on: bool,
    /// How many `a11y_hidden` elements enclose the walk right now; while it
    /// is above zero nothing is described.
    hidden: u32,
    /// How many enclosing `ScrollView`s can be scrolled by a write, so a node
    /// inside one can be asked to scroll into view.
    scrolled: u32,
    /// The nodes with a role that enclose the walk, innermost last.
    open: Vec<Open>,
    /// The layout containers that enclose the walk, innermost last.
    containers: Vec<Container>,
    /// The overlays written inside an `a11y_hidden` element, by node and
    /// instance: they are painted after the walk, away from that element.
    hidden_overlays: Vec<(usize, AnimSlot)>,
    /// The radio buttons of the frame: each one's place among the nodes and
    /// the `var` it is bound to.
    radios: Vec<(usize, SignalId)>,
    /// A modal overlay whose content is its own dialog gives no node of its
    /// own: the dialog it holds is the modal one (RFC-0066).
    pub(super) modal_pending: bool,
    /// For each node of the tree, how many containers enclosed it, so the
    /// "label beside it" rule can tell a `Row`'s own children from those of a
    /// container nested inside it.
    owners: Vec<u32>,
    /// The nodes a native or platform view described, by id: an assistive
    /// technology's action names one and reaches the view that owns it.
    pub(super) foreign: Vec<(AccessId, AccessForeign)>,
    /// The next id a view-described node gets, in the high range elements
    /// never use.
    next_foreign: u32,
}

/// The bit that tells a view-described node's id from an element's: elements
/// are indices of the lowered tree, far below it. A radio group's synthetic id
/// takes the bit above it (`radio_tree::GROUP_ID`), so the two cannot meet.
pub(super) const FOREIGN_NODE: u32 = 1 << 30;

impl AccessScratch {
    /// Takes what is walked until [`unhide`](Self::unhide) out of the tree
    /// (RFC-0066 §3: what is leaving is not in it).
    pub(super) fn hide(&mut self) {
        self.hidden += 1;
    }

    /// Whether `overlay`, as the instance `slot`, was written inside an
    /// element that is hidden.
    pub(super) fn hides_overlay(&self, overlay: &RenderNode, slot: AnimSlot) -> bool {
        self.hidden_overlays.contains(&(overlay_key(overlay), slot))
    }

    /// Ends a [`hide`](Self::hide).
    pub(super) fn unhide(&mut self) {
        self.hidden = self.hidden.saturating_sub(1);
    }
}

/// A node with a role whose subtree is being walked.
struct Open {
    /// Its index in the tree's `nodes`.
    node: usize,
    /// Whether the text inside names it (a button).
    from_content: bool,
    /// The text found inside so far, joined with a space.
    text: String,
    /// Whether it raised [`AccessScratch::scrolled`].
    scroller: bool,
}

/// A layout container whose subtree is being walked.
struct Container {
    /// Whether it is a `Row`, the only place a control is named by the label
    /// beside it.
    row: bool,
    /// How many nodes the tree held when the walk entered it.
    first: usize,
}

/// What [`Interpreter::access_enter`] opened, to close on the way out.
#[derive(Clone, Copy, Default)]
pub(super) struct Scope {
    /// An `a11y_hidden` element was entered.
    hidden: bool,
    /// A layout container was entered.
    container: bool,
    /// A node with a role was entered.
    node: bool,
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
    let tl = t.apply_point([rect.x, rect.y]);
    FrameRect::new(tl[0], tl[1], rect.w * t.scale[0], rect.h * t.scale[1])
}

impl Interpreter {
    /// How much room the interpreter's accessibility scratch holds, in
    /// elements. Zero until a frame has asked for a tree: what "a frame with
    /// the flag off allocates nothing extra" is asserted against.
    #[must_use]
    pub fn access_scratch_capacity(&self) -> usize {
        let scratch = &self.access;
        scratch.open.capacity()
            + scratch.containers.capacity()
            + scratch.owners.capacity()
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
        scratch.hidden = 0;
        scratch.scrolled = 0;
        scratch.open.clear();
        scratch.containers.clear();
        scratch.owners.clear();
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
            super::radio_tree::group(tree, &self.access.radios);
            tree.focus = focused.filter(|id| tree.node(*id).is_some());
        }
    }

    /// Enters a box: opens the node its role gives it, if it has one, and a
    /// layout container for the "label beside it" rule.
    pub(super) fn access_enter_box(&mut self, frame: &mut RenderFrame, b: &BoxFacts<'_>) -> Scope {
        if !self.access.on || self.access.hidden > 0 {
            return Scope::default();
        }
        if self.eval_bool_prop(b.attrs, "a11y_hidden") == Some(true) {
            self.access.hidden += 1;
            return Scope {
                hidden: true,
                ..Scope::default()
            };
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
        let from_content = node.as_ref().is_some_and(|n| n.role.names_from_content());
        // RFC-0018: the buttons bound to one `var` are one group.
        let radio = b
            .bound_sig
            .filter(|_| base == Some(AccessRole::RadioButton) && node.is_some());
        if let (Some(sig), Some(tree)) = (radio, frame.access()) {
            self.access.radios.push((tree.nodes.len(), sig));
        }
        self.open_scope(frame, node, b.name == "Row", from_content, scroller)
    }

    /// Leaves what [`access_enter_box`](Self::access_enter_box) (or another
    /// `access_enter_*`) opened.
    pub(super) fn access_leave(&mut self, frame: &mut RenderFrame, scope: Scope) {
        if scope.hidden {
            self.access.hidden -= 1;
            return;
        }
        if scope.node {
            if let Some(open) = self.access.open.pop() {
                if open.scroller {
                    self.access.scrolled -= 1;
                }
                if let Some(tree) = frame.access_mut() {
                    let node = &mut tree.nodes[open.node];
                    if open.from_content && node.name.is_none() && !open.text.is_empty() {
                        node.name = Some(open.text);
                    }
                }
            }
        }
        if scope.container {
            if let Some(container) = self.access.containers.pop() {
                if container.row {
                    self.name_from_label_beside(frame, container.first);
                }
            }
        }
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
        if !self.access.on || self.access.hidden > 0 || text.is_empty() {
            return;
        }
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            return;
        }
        if let Some(open) = self.access.open.last_mut().filter(|o| o.from_content) {
            if !open.text.is_empty() {
                open.text.push(' ');
            }
            open.text.push_str(text);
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
        if !self.access.on || self.access.hidden > 0 {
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
        if !self.access.on || self.access.hidden > 0 {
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
            let first = frame.access().map_or(0, |tree| tree.nodes.len());
            self.access.containers.push(Container { row: false, first });
            self.push_native_children(frame, id, &description, slot, transform);
            self.access.containers.pop();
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
        if !self.access.on || self.access.hidden > 0 {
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
        if !self.access.on || self.access.hidden > 0 {
            return Scope::default();
        }
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            self.access.hidden += 1;
            return Scope {
                hidden: true,
                ..Scope::default()
            };
        }
        if !host {
            return Scope::default();
        }
        let node = elem.map(|elem| {
            let label = self.access_label(attrs);
            self.leaf(AccessRole::TabList, elem, label, bounds(rect, transform))
        });
        self.open_scope(frame, node, false, false, false)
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
        if !self.access.on || self.access.hidden > 0 {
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
        self.open_scope(frame, node, false, false, false)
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
        if !self.access.on || self.access.hidden > 0 {
            return Scope::default();
        }
        if self.eval_bool_prop(attrs, "a11y_hidden") == Some(true) {
            self.access.hidden += 1;
            return Scope {
                hidden: true,
                ..Scope::default()
            };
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
        self.open_scope(frame, node, false, false, false)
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
        AccessNode {
            id: AccessId(elem),
            parent: None,
            role,
            name,
            description: None,
            value: None,
            text: None,
            bounds,
            flags: AccessFlags::empty(),
            actions: if self.access.scrolled > 0 {
                AccessActions::SCROLL_INTO_VIEW
            } else {
                AccessActions::empty()
            },
            live: AccessLive::Off,
            described_by: None,
            foreign: None,
        }
    }

    /// Pushes a node that encloses nothing the walk will visit.
    fn push_leaf(&mut self, frame: &mut RenderFrame, node: AccessNode) {
        let _ = self.push_node(frame, node);
    }

    /// Appends `node` to the tree under the innermost open node.
    fn push_node(&mut self, frame: &mut RenderFrame, mut node: AccessNode) -> Option<usize> {
        let tree = frame.access_mut()?;
        if node.parent.is_none() {
            node.parent = self.access.open.last().map(|o| tree.nodes[o.node].id);
        }
        let index = tree.nodes.len();
        tree.nodes.push(node);
        self.access
            .owners
            .push(u32::try_from(self.access.containers.len()).unwrap_or(u32::MAX));
        Some(index)
    }

    /// Opens a scope: the node (if any) and a container around the walk of
    /// its children.
    fn open_scope(
        &mut self,
        frame: &mut RenderFrame,
        node: Option<AccessNode>,
        row: bool,
        from_content: bool,
        scroller: bool,
    ) -> Scope {
        let first = frame.access().map_or(0, |t| t.nodes.len());
        // The node belongs to the container outside it, so it is pushed
        // before this scope's own container is.
        let mut scope = Scope::default();
        if let Some(node) = node {
            if let Some(index) = self.push_node(frame, node) {
                if scroller {
                    self.access.scrolled += 1;
                }
                self.access.open.push(Open {
                    node: index,
                    from_content,
                    text: String::new(),
                    scroller,
                });
                scope.node = true;
            }
        }
        self.access.containers.push(Container { row, first });
        scope.container = true;
        scope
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
                let (max_x, max_y) = self.scroll_reach(b.attrs, (cw - b.rect.w, ch - b.rect.h));
                node.value = Some(AccessValue::Scroll { x, y, max_x, max_y });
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
        if let Some(text) = self
            .eval_str_prop(attrs, "a11y_description")
            .filter(|t| !t.is_empty())
        {
            node.description = Some(text);
        }
        if let Some(text) = self.eval_str_prop(attrs, "a11y_value") {
            node.value = Some(AccessValue::Text(text));
        }
        // A built-in switch called something else is a state, not a value.
        if node.role != AccessRole::Switch {
            if let Some(AccessValue::Toggled(on)) = node.value {
                node.value = None;
                if on {
                    node.flags.insert(AccessFlags::CHECKED);
                }
            }
        }
        let checked = self.eval_bool_prop(attrs, "a11y_checked");
        match (node.role, checked) {
            (AccessRole::Switch, Some(on)) => node.value = Some(AccessValue::Toggled(on)),
            (AccessRole::Switch, None) if !built_in && node.value.is_none() => {
                node.value = Some(AccessValue::Toggled(false));
            }
            (_, Some(true)) => node.flags.insert(AccessFlags::CHECKED),
            _ => {}
        }
        if self.eval_bool_prop(attrs, "a11y_mixed") == Some(true) {
            node.flags.insert(AccessFlags::MIXED);
        }
        if self.eval_bool_prop(attrs, "a11y_selected") == Some(true) {
            node.flags.insert(AccessFlags::SELECTED);
        }
        match self.eval_bool_prop(attrs, "a11y_expanded") {
            Some(true) => node.flags.insert(AccessFlags::EXPANDED),
            Some(false) => node.flags.insert(AccessFlags::COLLAPSED),
            None => {}
        }
        if self.eval_bool_prop(attrs, "a11y_disabled") == Some(true) {
            node.flags.insert(AccessFlags::DISABLED);
        }
        self.apply_announcements(node, attrs);
    }

    /// What RFC-0066 adds for a reader: whether a change is announced
    /// (`a11y_live`), what describes the element (`a11y_described_by`) and the
    /// range of a value (`a11y_value_min`, `a11y_value_max`, `a11y_value_step`).
    /// Each is read only when the element writes it.
    fn apply_announcements(&mut self, node: &mut AccessNode, attrs: &[Attr]) {
        if let Some(word) = Self::enum_prop(attrs, "a11y_live") {
            node.live = match word {
                "polite" => AccessLive::Polite,
                "assertive" => AccessLive::Assertive,
                _ => AccessLive::Off,
            };
        }
        if attrs.iter().any(|a| a.name.as_str() == "a11y_described_by") {
            if let Some(uid) = self.element_ref(attrs, "a11y_described_by") {
                node.described_by = self
                    .prev_elem_uids
                    .iter()
                    .find(|(_, u)| *u == uid)
                    .map(|(index, _)| AccessId(*index));
            }
        }
        if matches!(
            node.role,
            AccessRole::Slider | AccessRole::ProgressBar | AccessRole::SpinButton
        ) {
            let min = self.eval_float_prop(attrs, "a11y_value_min");
            let max = self.eval_float_prop(attrs, "a11y_value_max");
            let step = self.eval_float_prop(attrs, "a11y_value_step");
            if min.is_some() || max.is_some() || step.is_some() {
                // The number the element reports: its own, when a built-in
                // control reported one; else the text of `a11y_value`.
                let (value, was_min, was_max, was_step) = match &node.value {
                    Some(AccessValue::Number {
                        value,
                        min,
                        max,
                        step,
                    }) => (Some(*value), Some(*min), Some(*max), *step),
                    Some(AccessValue::Text(t)) => (t.trim().parse::<f64>().ok(), None, None, None),
                    _ => (None, None, None, None),
                };
                let min = min.or(was_min).unwrap_or(0.0);
                let max = max.or(was_max).unwrap_or(1.0);
                node.value = Some(AccessValue::Number {
                    value: value.unwrap_or(min),
                    min,
                    max,
                    step: step.or(was_step),
                });
            }
        }
    }

    /// The "label beside it" rule (RFC-0042 §3): a switch, checkbox or radio
    /// button nothing else names is named by the next `Text` in the same `Row`,
    /// and that `Text` is then part of its name and not a node of its own, as
    /// the text inside a button is. Left in, a reader would say it twice.
    ///
    /// Runs when the `Row` is left, over the nodes it held: those it owns
    /// itself, not the ones in containers nested inside it.
    fn name_from_label_beside(&mut self, frame: &mut RenderFrame, first: usize) {
        let Some(tree) = frame.access_mut() else {
            return;
        };
        // This `Row`'s container has just been popped.
        let depth = u32::try_from(self.access.containers.len() + 1).unwrap_or(u32::MAX);
        let owners = &mut self.access.owners;
        let mut consumed: Vec<usize> = Vec::new();
        for i in first..tree.nodes.len() {
            let wants = matches!(
                tree.nodes[i].role,
                AccessRole::Switch | AccessRole::CheckBox | AccessRole::RadioButton
            ) && tree.nodes[i].name.is_none()
                && owners.get(i) == Some(&depth);
            if !wants {
                continue;
            }
            let label = (i + 1..tree.nodes.len()).find(|&j| {
                owners.get(j) == Some(&depth) && tree.nodes[j].role == AccessRole::Label
            });
            if let Some(j) = label {
                let name = tree.nodes[j].name.clone();
                tree.nodes[i].name = name;
                consumed.push(j);
            }
        }
        // Back to front, so each removal leaves the indices still to come.
        // Nothing else holds an index past `first`: the nodes open around the
        // walk were pushed before this `Row`, and a `Label` has no children.
        consumed.sort_unstable();
        consumed.dedup();
        for j in consumed.into_iter().rev() {
            tree.nodes.remove(j);
            owners.remove(j);
        }
    }
}
