//! Style states, responsive blocks and style spreads (RFC-0012, RFC-0016,
//! RFC-0024).
//!
//! An element's base attributes and its `on <state>` blocks stay separate
//! until paint, so a state resolves each frame against the live mask: the
//! router's pointer, focus and drag bits, the prop-driven ones (`checked`,
//! `selected`, `invalid`), and a responsive block's viewport condition. This is
//! that resolution, the `..style` spreads and style values that produce the
//! base and the blocks, and the check that every breakpoint a block names is
//! one the theme declares.

use super::{Interpreter, StyleDef};
use crate::diagnostics::CompileError;
use crate::interp::env::Value;
use crate::parser::ast::{Attr, AttrKind, Expr, StateBlock, StyleStateKind};
use crate::symbol::Symbol;

/// Inserts `attr` into a resolved style set, replacing any existing attribute
/// with the same name and sub-property axis (last-wins) or appending it, so a
/// spread/inline override cleanly supersedes an earlier value (RFC-0016).
fn override_attr(set: &mut Vec<Attr>, attr: Attr) {
    if let Some(existing) = set
        .iter_mut()
        .find(|a| a.name == attr.name && a.axis == attr.axis)
    {
        *existing = attr;
    } else {
        set.push(attr);
    }
}

/// The value a state-only attribute rests at, for a base that does not write
/// it: nothing visible (a fully transparent colour, no width, no offset).
/// `None` for an attribute with no such rest, which then keeps whatever the base
/// writes.
fn resting_value(name: &str, span: crate::diagnostics::Span) -> Option<Expr> {
    match name {
        // Transparent, and tagged as carrying alpha so it is not read as the
        // opaque black `0` would be.
        "overlay" | "outline" => Some(Expr::IntLit(crate::lexer::COLOR_HAS_ALPHA_TAG, span)),
        "outline_width" | "outline_offset" => Some(Expr::IntLit(0, span)),
        _ => None,
    }
}

/// RFC-0059: a state that moves an attribute with `with` moves it back on the
/// same curve when the state ends.
///
/// `override_state_attr` keeps the base's `with` when a block gives a bare
/// value. This closes the other direction, once, when the element is lowered,
/// so a frame costs what it did:
///
/// - the base value of an attribute a block animates takes the block's curve,
///   unless it has one of its own, and where the base does not write the
///   attribute at all and it has a resting value (`overlay`, `outline`, the
///   outline's width and offset) the rest is written for it;
/// - every block's animated value of the same attribute shares one animation
///   identity (the base's, else the first block's), so `hover` to `pressed`
///   retargets one motion and does not start a second.
///
/// An element with no state block, or none with a `with`, is not touched.
pub(super) fn inherit_state_motion(base: &mut Vec<Attr>, blocks: &mut [StateBlock]) {
    fn animated(a: &Attr) -> Option<(&Expr, crate::diagnostics::Span)> {
        match &a.kind {
            AttrKind::Prop {
                value: Expr::Animated { anim, span, .. },
            } => Some((anim, *span)),
            _ => None,
        }
    }
    let mut names: Vec<(crate::Symbol, Option<crate::Symbol>)> = Vec::new();
    for a in blocks.iter().flat_map(|b| &b.attrs) {
        if animated(a).is_some() && !names.iter().any(|(n, x)| *n == a.name && *x == a.axis) {
            names.push((a.name.clone(), a.axis.clone()));
        }
    }
    for (name, axis) in names {
        let first = blocks
            .iter()
            .flat_map(|b| &b.attrs)
            .find(|a| a.name == name && a.axis == axis && animated(a).is_some())
            .and_then(animated)
            .map(|(anim, span)| (anim.clone(), span));
        let Some((state_anim, state_span)) = first else {
            continue;
        };
        let at = base.iter().position(|a| a.name == name && a.axis == axis);
        // The base has a curve of its own, and with it the identity; else the
        // base takes the block's curve (written for it where there is none).
        let key = if let Some((_, span)) = at.and_then(|i| animated(&base[i])) {
            span
        } else {
            if let Some(i) = at {
                if let AttrKind::Prop { value } = &mut base[i].kind {
                    let inner = std::mem::replace(value, Expr::IntLit(0, state_span));
                    *value = Expr::Animated {
                        value: Box::new(inner),
                        anim: Box::new(state_anim),
                        span: state_span,
                    };
                }
            } else {
                let Some(rest) = resting_value(name.as_str(), state_span) else {
                    continue;
                };
                base.push(Attr {
                    name: name.clone(),
                    axis: axis.clone(),
                    kind: AttrKind::Prop {
                        value: Expr::Animated {
                            value: Box::new(rest),
                            anim: Box::new(state_anim),
                            span: state_span,
                        },
                    },
                    span: state_span,
                });
            }
            state_span
        };
        for a in blocks.iter_mut().flat_map(|b| &mut b.attrs) {
            if a.name != name || a.axis != axis {
                continue;
            }
            if let AttrKind::Prop {
                value: Expr::Animated { span, .. },
            } = &mut a.kind
            {
                *span = key;
            }
        }
    }
}

/// Builds a flat attribute list for *validation only* (RFC-0016): the base
/// attributes followed by every `on <state>` block's attributes, so a state
/// block's `bg:`/`scale:`/… is checked against the intrinsic's §5 contract just
/// like an inline attribute. Never emitted, rendering keeps base and states
/// separate so states resolve per-frame against the live mask.
pub(super) fn attrs_with_states<'a>(
    base: &'a [Attr],
    states: &[StateBlock],
) -> std::borrow::Cow<'a, [Attr]> {
    if states.is_empty() {
        return std::borrow::Cow::Borrowed(base);
    }
    let mut all = base.to_vec();
    for sb in states {
        all.extend(sb.attrs.iter().cloned());
    }
    std::borrow::Cow::Owned(all)
}

/// The `StyleState` bit a single [`StyleStateKind`] maps to (RFC-0024).
fn state_bit(kind: StyleStateKind) -> crate::interp::events::StyleState {
    use crate::interp::events::StyleState;
    match kind {
        StyleStateKind::Hover => StyleState::HOVER,
        StyleStateKind::Pressed => StyleState::PRESSED,
        StyleStateKind::Focused => StyleState::FOCUSED,
        StyleStateKind::Disabled => StyleState::DISABLED,
        StyleStateKind::Checked => StyleState::CHECKED,
        StyleStateKind::Selected => StyleState::SELECTED,
        StyleStateKind::Invalid => StyleState::INVALID,
        StyleStateKind::Indeterminate => StyleState::INDETERMINATE,
        StyleStateKind::Dragging => StyleState::DRAGGING,
        StyleStateKind::FocusVisible => StyleState::FOCUS_VISIBLE,
        StyleStateKind::FocusWithin => StyleState::FOCUS_WITHIN,
        StyleStateKind::Enter => StyleState::ENTERING,
        StyleStateKind::Leave => StyleState::LEAVING,
        StyleStateKind::DropTarget => StyleState::DROP_TARGET,
    }
}

/// Whether a responsive block's viewport condition holds (RFC-0016).
///
/// A breakpoint nobody declared never holds. It has already been reported
/// when the view was lowered, and reading it as "always" or as zero would make
/// the block apply at every size, which is the one outcome worse than not
/// applying at all.
pub(super) fn viewport_holds(
    cond: &crate::parser::ast::ViewportCond,
    viewport: (f32, f32),
    theme: &super::theme::Theme,
) -> bool {
    use crate::parser::ast::{Breakpoint, ViewportAxis, ViewportOp};
    let at = match &cond.breakpoint {
        Breakpoint::Px(px) => *px,
        Breakpoint::Named(name, _) => match theme.breakpoint(name.as_str()) {
            Some(px) => px,
            None => return false,
        },
    };
    let extent = match cond.axis {
        ViewportAxis::Width => viewport.0,
        ViewportAxis::Height => viewport.1,
    };
    match cond.op {
        ViewportOp::AtLeast => extent >= at,
        ViewportOp::Below => extent < at,
    }
}

/// The combined-selector mask a state block requires (RFC-0024): every state in
/// `states` must be active for the block to apply.
fn state_block_mask(sb: &StateBlock) -> crate::interp::events::StyleState {
    sb.states
        .iter()
        .fold(crate::interp::events::StyleState::empty(), |m, &k| {
            m.union(state_bit(k))
        })
}

/// Resolves an element's effective attributes for the current interaction state
/// (RFC-0016 §"Resolution order", extended by RFC-0024 §2): a block applies when
/// its required mask is a **subset** of the live `StyleState` (all its states are
/// active). Matching blocks overlay the base last-wins, ordered by **specificity**
/// (number of states, a combined `on focused+hover` beats a single `on hover`)
/// then **declaration order** for equal specificity.
///
/// The common stateless case (no blocks) borrows the base with no allocation.
///
/// A responsive block (RFC-0016, `on width >= md`) also has to have its viewport
/// condition hold, which `holds` answers. It counts as one unit of specificity,
/// the same as a single interaction state, so declaration order settles a tie
/// between `on hover` and `on width >= md` exactly as it settles one between two
/// states.
pub(super) fn resolve_state_attrs<'a>(
    base: &'a [Attr],
    state_blocks: &[StateBlock],
    active: crate::interp::events::StyleState,
    remote: &std::collections::HashMap<u32, crate::interp::events::StyleState>,
    holds: &dyn Fn(&crate::parser::ast::ViewportCond) -> bool,
) -> std::borrow::Cow<'a, [Attr]> {
    if state_blocks.is_empty() {
        return std::borrow::Cow::Borrowed(base);
    }
    let matching = matching_blocks(state_blocks, active, remote, holds);
    if matching.is_empty() {
        return std::borrow::Cow::Borrowed(base);
    }
    let mut resolved = base.to_vec();
    for (_, idx) in matching {
        for a in &state_blocks[idx].attrs {
            override_state_attr(&mut resolved, a.clone());
        }
    }
    std::borrow::Cow::Owned(resolved)
}

/// The state blocks of `state_blocks` that apply now, as `(specificity,
/// index)` in the order they overlay the base: lowest specificity first, then
/// declaration order, so a more specific (or later) block wins on a property
/// both set. Shared by the paint walk and the inspector, which must agree on
/// which block set a value.
pub(super) fn matching_blocks(
    state_blocks: &[StateBlock],
    active: crate::interp::events::StyleState,
    remote: &std::collections::HashMap<u32, crate::interp::events::StyleState>,
    holds: &dyn Fn(&crate::parser::ast::ViewportCond) -> bool,
) -> Vec<(u32, usize)> {
    let mut matching: Vec<(u32, usize)> = state_blocks
        .iter()
        .enumerate()
        .filter_map(|(i, sb)| {
            let required = state_block_mask(sb);
            let viewport_ok = sb.viewport.as_ref().is_none_or(holds);
            // RFC-0062: every state of another element named by the block holds
            // there too. A name that did not resolve, or an element not drawn
            // this frame, holds nothing.
            let remote_ok = sb.remote.iter().all(|r| {
                r.target
                    .and_then(|t| remote.get(&t))
                    .is_some_and(|m| m.contains(state_bit(r.kind)))
            });
            let spec = required.count() + sb.remote.len() as u32 + u32::from(sb.viewport.is_some());
            (active.contains(required) && viewport_ok && remote_ok).then_some((spec, i))
        })
        .collect();
    // The `(spec, idx)` tuples sort lexicographically.
    matching.sort_unstable();
    matching
}

/// Inserts a state-block attr over the resolved base set, keeping the base's
/// `with` animation shell when the state provides a bare value, the
/// RFC-0010 × RFC-0012/0016 state-driven-animation contract:
/// `blur: 0 with anim.spring()` + `on hover { blur: 16 }` must *animate* to
/// 16, not pop. The state changes the target; the base owns the curve. The
/// wrapped value reuses the base `Animated` node's span, which is the
/// persisted `Motion`'s key, so entering and leaving the state retargets
/// one interruptible animation instead of restarting a fresh one each flip.
fn override_state_attr(set: &mut Vec<Attr>, attr: Attr) {
    let Some(existing) = set
        .iter_mut()
        .find(|a| a.name == attr.name && a.axis == attr.axis)
    else {
        set.push(attr);
        return;
    };
    if let (
        AttrKind::Prop {
            value: Expr::Animated { anim, span, .. },
        },
        AttrKind::Prop { value: incoming },
    ) = (&existing.kind, &attr.kind)
    {
        if !matches!(incoming, Expr::Animated { .. }) {
            let wrapped = Attr {
                kind: AttrKind::Prop {
                    value: Expr::Animated {
                        value: Box::new(incoming.clone()),
                        anim: anim.clone(),
                        span: *span,
                    },
                },
                ..attr.clone()
            };
            *existing = wrapped;
            return;
        }
    }
    *existing = attr;
}

impl Interpreter {
    /// The router's interaction states of element `index`, with `focus_within`
    /// added when a block asked for it (RFC-0062): held by the focused element
    /// and every ancestor of it in the layout tree. The chain is built the first
    /// time a frame asks, and nothing is built unless a block names the state.
    pub(super) fn element_style_state(&mut self, index: u32) -> crate::interp::events::StyleState {
        let state = self.router.style_state(index);
        if !self.state_uses.focus_within {
            return state;
        }
        if self.focus_chain.is_none() {
            let mut chain = Vec::new();
            let mut node = self
                .router
                .focused_element()
                .and_then(|f| self.atlas.node_at(f));
            while let Some(n) = node {
                chain.extend(self.atlas.node_index(n));
                node = self.atlas.parent_node(n);
            }
            self.focus_chain = Some(chain);
        }
        if self
            .focus_chain
            .as_ref()
            .is_some_and(|c| c.contains(&index))
        {
            state.union(crate::interp::events::StyleState::FOCUS_WITHIN)
        } else {
            state
        }
    }

    /// What an element's `on enter` and `on leave` blocks need to know
    /// (RFC-0066 §3): `ENTERING` on the first frame an element with an `on
    /// enter` is drawn, `LEAVING` while it is in a branch that has gone.
    /// Nothing is read, and nothing allocated, in a program that has neither.
    pub(super) fn motion_state(
        &mut self,
        key: Option<u64>,
        blocks: &[StateBlock],
    ) -> crate::interp::events::StyleState {
        use crate::interp::events::StyleState;
        let mut state = StyleState::empty();
        if !(self.state_uses.enter || self.state_uses.leave) {
            return state;
        }
        if self.anim_slot.leave != 0 {
            state = state.union(StyleState::LEAVING);
        }
        if let Some(key) = key.filter(|_| {
            self.state_uses.enter
                && blocks
                    .iter()
                    .any(|b| b.states.contains(&StyleStateKind::Enter))
        }) {
            if !self.entered_prev.contains(&key) {
                state = state.union(StyleState::ENTERING);
                self.entering_seq = self.frame_seq;
                // The frame after this one is where it moves to its own
                // values, so one has to be asked for.
                self.any_active = true;
            }
            self.entered_now.insert(key);
        }
        state
    }

    /// Publishes, before the frame paints, the states of every element a state
    /// block names (RFC-0062 §5): the router's pointer and focus states and the
    /// value states layout read, so that an element written *before* the one it
    /// follows sees this frame's. The element replaces it with the same mask
    /// when it paints.
    pub(super) fn publish_named_states(&mut self, table: &[(u32, u32)]) {
        for &(index, uid) in table {
            if self.remote_targets.contains(&uid) {
                let value = self
                    .elem_value_states
                    .get(&uid)
                    .copied()
                    .unwrap_or_default();
                // A disabled element has no pointer or focus state, as the router
                // reports it; its value states are still its own.
                let pointer = if value.contains(crate::interp::events::StyleState::DISABLED) {
                    crate::interp::events::StyleState::empty()
                } else {
                    self.element_style_state(index)
                };
                let state = pointer.union(value);
                self.elem_states.insert(uid, state);
            }
        }
    }

    /// Checks the names an element points at with `anchor_to` and
    /// `a11y_described_by` (RFC-0066 §5): a bare word that is neither an `as` tag
    /// in scope nor anything the view binds names nothing. A text, or a word
    /// the view binds, is the window-wide form and is left alone.
    pub(super) fn check_element_refs(&mut self, attrs: &[Attr]) {
        for attr in attrs {
            if !matches!(attr.name.as_str(), "anchor_to" | "a11y_described_by") {
                continue;
            }
            let AttrKind::Prop {
                value: Expr::Ident(name, span),
            } = &attr.kind
            else {
                continue;
            };
            // A name starting with `$` is the compiler's own (the anchor a
            // drawn menu hangs from, like `$window`); no program writes one.
            if name.as_str().starts_with('$') {
                continue;
            }
            let key = Symbol::intern(&format!("@{}", name.as_str()));
            if self.env.lookup(&key).is_some() || self.env.lookup(name).is_some() {
                continue;
            }
            let names = self
                .env
                .names()
                .filter_map(|k| k.as_str().strip_prefix('@'));
            let hint = crate::util::closest_match(name.as_str(), names).map(str::to_string);
            self.errors.push(CompileError::UnknownStateTarget {
                span: *span,
                name: name.as_str().to_string(),
                hint,
                attr: Some(attr.name.as_str().to_string()),
            });
        }
    }

    /// Declares, before a view's body (a `when` branch, a `for` body, a slot's
    /// block) is lowered, the identity of every element in it tagged `as name`,
    /// so that a state block can name an element written after it
    /// (RFC-0062 §5). The scan stops at a nested `for` or route, which declare
    /// their own, and costs nothing when no element is named.
    ///
    /// It goes into a `when`'s branches: a name tagged there is declared here,
    /// beside the elements that may name it from outside (`a11y_described_by`
    /// on the box around the `when`), and marked, so the branch reuses the
    /// identity instead of declaring another (`reuse`). A branch that is not
    /// mounted has nothing at that identity, and the name points at nothing.
    /// The block given to another view is the same: the first place the view
    /// puts it has the identity, and any other has its own.
    ///
    /// `called` is the identity a call of the view gave its name, when the call
    /// is tagged `as name`: the first root element has that one, whatever it is
    /// called inside.
    pub(super) fn declare_state_names(
        &mut self,
        members: &[crate::parser::ast::Member],
        reuse: bool,
        called: Option<u32>,
    ) {
        use crate::parser::ast::Member;
        struct Named<'a> {
            name: &'a Symbol,
            hoisted: bool,
            root: bool,
            element: &'a crate::parser::ast::ElementNode,
        }
        fn scan<'a>(
            it: &Interpreter,
            members: &'a [Member],
            names: &mut Vec<Named<'a>>,
            hoisted: bool,
            mut root: bool,
        ) {
            for member in members {
                match member {
                    Member::Element(el) => {
                        if let Some(name) = &el.anchor_name {
                            if !names.iter().any(|n| n.name == name) {
                                names.push(Named {
                                    name,
                                    hoisted,
                                    root,
                                    element: el,
                                });
                            }
                            root = false;
                        }
                        let before = names.len();
                        scan(it, &el.children, names, hoisted, false);
                        if names.len() > before && it.is_user_view_call(el) {
                            for name in &mut names[before..] {
                                name.hoisted = true;
                            }
                        }
                        for slot in el.slot_members() {
                            scan(it, slot, names, true, false);
                        }
                    }
                    Member::When { then, els, .. } => {
                        let before = names.len();
                        scan(it, then, names, true, root);
                        if let Some(els) = els {
                            scan(it, els, names, true, root);
                        }
                        root = root && !names[before..].iter().any(|n| n.root);
                    }
                    Member::For { body, .. } => scan(it, body, names, true, false),
                    _ => {}
                }
            }
        }
        let mut names = Vec::new();
        scan(self, members, &mut names, false, true);
        for Named {
            name,
            hoisted,
            root,
            element,
        } in names
        {
            let key = Symbol::intern(&format!("@{}", name.as_str()));
            let mark = Symbol::intern(&format!("@^{}", name.as_str()));
            if reuse && self.env.lookup(&mark).is_some() && self.env.lookup(&key).is_some() {
                continue;
            }
            self.state_uses.names = true;
            let uid = called
                .filter(|_| root)
                .unwrap_or_else(|| self.fresh_elem_uid());
            // What a command call on this name reaches (RFC-0070 §4). The slot
            // is filled when the element lowers; a branch that never shows
            // keeps `None`, which is an ordinary `not_mounted` answer.
            self.command_targets
                .entry(uid)
                .or_insert(super::commands::CommandTarget {
                    view: Symbol::intern(element.name.as_str()),
                    declaration: element.declaration.as_ref().map(std::sync::Arc::clone),
                    slot: None,
                    generation: self.native_generation,
                });
            self.env.push(key, Value::Int(i64::from(uid)));
            if hoisted {
                self.env.push(mark, Value::Unit);
            }
        }
    }

    /// Lowers a body that opens a scope of its own, `declare_state_names` first.
    pub(super) fn lower_scope(
        &mut self,
        members: &[crate::parser::ast::Member],
        known_views: &[&str],
    ) -> Vec<super::RenderNode> {
        self.declare_state_names(members, false, None);
        self.lower_members(members, known_views)
    }

    /// Resolves the names in `blocks` that refer to other elements (RFC-0062
    /// §5) against the elements tagged `as name` so far in this view, and
    /// notes which features the frame has to pay for. A name nothing declared
    /// is `UnknownStateTarget`.
    pub(super) fn resolve_remote_states(&mut self, blocks: &mut [StateBlock]) {
        // RFC-0066 §3: `on enter` and `on leave` are blocks of paint values, and
        // an element has one of each.
        for kind in [StyleStateKind::Enter, StyleStateKind::Leave] {
            let mut seen = false;
            for block in blocks.iter().filter(|b| b.states.contains(&kind)) {
                if kind == StyleStateKind::Enter {
                    self.state_uses.enter = true;
                } else {
                    self.state_uses.leave = true;
                }
                if seen {
                    self.errors.push(CompileError::DuplicateStateBlock {
                        span: block.span,
                        state: kind.as_str().to_string(),
                    });
                }
                seen = true;
                for attr in &block.attrs {
                    if crate::interp::intrinsics::is_layout_attribute(attr.name.as_str()) {
                        self.errors.push(CompileError::LayoutInStateBlock {
                            span: attr.span,
                            name: attr.name.as_str().to_string(),
                            state: kind.as_str().to_string(),
                        });
                    }
                }
            }
        }
        for block in blocks {
            if block.states.contains(&StyleStateKind::FocusWithin)
                || block
                    .remote
                    .iter()
                    .any(|r| r.kind == StyleStateKind::FocusWithin)
            {
                self.state_uses.focus_within = true;
            }
            // Layout is computed before states, so a block that follows another
            // element's states, or focus within, can only paint.
            let state = block
                .remote
                .first()
                .map(|r| format!("{}.{}", r.name.as_str(), r.kind.as_str()))
                .or_else(|| {
                    block
                        .states
                        .contains(&StyleStateKind::FocusWithin)
                        .then(|| "focus_within".to_string())
                });
            if let Some(state) = state {
                for attr in &block.attrs {
                    if crate::interp::intrinsics::is_layout_attribute(attr.name.as_str()) {
                        self.errors.push(CompileError::LayoutInStateBlock {
                            span: attr.span,
                            name: attr.name.as_str().to_string(),
                            state: state.clone(),
                        });
                    }
                }
            }
            for remote in &mut block.remote {
                let key = Symbol::intern(&format!("@{}", remote.name.as_str()));
                if let Some(Value::Int(uid)) = self.env.lookup(&key) {
                    remote.target = u32::try_from(*uid).ok();
                    self.remote_targets.extend(remote.target);
                } else {
                    remote.target = None;
                    let names = self
                        .env
                        .names()
                        .filter_map(|k| k.as_str().strip_prefix('@'));
                    let hint =
                        crate::util::closest_match(remote.name.as_str(), names).map(str::to_string);
                    self.errors.push(CompileError::UnknownStateTarget {
                        span: remote.span,
                        name: remote.name.as_str().to_string(),
                        hint,
                        attr: None,
                    });
                }
            }
        }
    }

    /// The prop/value-driven style states an element contributes (RFC-0024), on
    /// top of the router's pointer/focus/drag states: `checked` (a value-widget's
    /// bound value is true), `selected` (the `selected:` prop, or a `RadioButton`
    /// whose `bind == value`), `invalid` (the `invalid:` prop), and
    /// `indeterminate` (a `Checkbox`'s mixed prop). `checked` and `indeterminate`
    /// are mutually exclusive, `indeterminate` clears `checked` (RFC-0024).
    pub(super) fn prop_style_state(
        &mut self,
        attrs: &[Attr],
        bound_sig: Option<super::env::SignalId>,
        name: &str,
    ) -> crate::interp::events::StyleState {
        use crate::interp::events::StyleState;
        let mut s = StyleState::empty();
        if self.eval_bool_prop(attrs, "selected") == Some(true) {
            s = s.union(StyleState::SELECTED);
        }
        if self.eval_bool_prop(attrs, "invalid") == Some(true) {
            s = s.union(StyleState::INVALID);
        }
        let indeterminate =
            name == "Checkbox" && self.eval_bool_prop(attrs, "indeterminate") == Some(true);
        if indeterminate {
            s = s.union(StyleState::INDETERMINATE);
        }
        // `checked` from a value-widget's bound bool, suppressed while mixed.
        if matches!(name, "Checkbox" | "Toggle") && !indeterminate {
            let checked =
                bound_sig.is_some_and(|sig| self.ctx.peek_signal(sig).as_bool().unwrap_or(false));
            if checked {
                s = s.union(StyleState::CHECKED);
            }
        }
        // `selected` from a `RadioButton` whose group var equals its value.
        if name == "RadioButton" {
            let value = self.eval_str_prop(attrs, "value").unwrap_or_default();
            let selected = bound_sig.is_some_and(
                |sig| matches!(self.ctx.peek_signal(sig), Value::Str(v) if v == value),
            );
            if selected {
                s = s.union(StyleState::SELECTED);
            }
        }
        s
    }

    /// Reports every responsive block that names a breakpoint the theme does
    /// not declare (RFC-0016), once per written block.
    ///
    /// Once per *span*, because the same element is lowered again for every
    /// row of a `for` and on every re-lowering, and a diagnostic repeated per
    /// row is a diagnostic nobody reads.
    pub(super) fn check_breakpoints(&mut self, blocks: &[StateBlock]) {
        for block in blocks {
            let Some(crate::parser::ast::ViewportCond {
                breakpoint: crate::parser::ast::Breakpoint::Named(name, span),
                ..
            }) = &block.viewport
            else {
                continue;
            };
            if self.theme.breakpoint(name.as_str()).is_some() {
                continue;
            }
            let already = self
                .errors
                .iter()
                .any(|e| matches!(e, CompileError::UnknownBreakpoint { span: s, .. } if s == span));
            if already {
                continue;
            }
            let names = self.theme.breakpoint_names();
            self.errors.push(CompileError::UnknownBreakpoint {
                span: *span,
                name: name.as_str().to_string(),
                hint: crate::util::closest_match(name.as_str(), names.iter().map(String::as_str))
                    .map(str::to_string),
            });
        }
    }

    /// Expands `..style` spreads (RFC-0016) in an attribute list into a flat
    /// set: each spread splices the referenced style's attributes in written
    /// order (a later spread overrides an earlier one), then inline attributes
    /// override every spread. The common, spread-free case returns a plain
    /// clone with no work. A spread that doesn't resolve to a known style is a
    /// [`CompileError::NotAStyle`].
    pub(super) fn expand_style_spreads(&mut self, attrs: &[Attr]) -> (Vec<Attr>, Vec<StateBlock>) {
        if !attrs
            .iter()
            .any(|a| matches!(a.kind, AttrKind::Spread { .. }))
        {
            return (attrs.to_vec(), Vec::new());
        }
        let mut resolved: Vec<Attr> = Vec::new();
        let mut states: Vec<StateBlock> = Vec::new();
        // 1) Spreads first, in written order. Each spread contributes its base
        //    attributes (last-write-wins) and appends its `on <state>` blocks
        //    (a later spread's block of the same state wins at resolve time).
        for a in attrs {
            if let AttrKind::Spread { value } = &a.kind {
                match self.resolve_style_expr(value) {
                    Some(def) => {
                        for sa in def.base {
                            override_attr(&mut resolved, sa);
                        }
                        states.extend(def.states);
                    }
                    None => self.errors.push(CompileError::NotAStyle { span: a.span }),
                }
            }
        }
        // 2) Inline attributes win over the spreads.
        for a in attrs {
            if !matches!(a.kind, AttrKind::Spread { .. }) {
                override_attr(&mut resolved, a.clone());
            }
        }
        inherit_state_motion(&mut resolved, &mut states);
        (resolved, states)
    }

    /// Resolves a style expression to a [`StyleDef`] (base attributes + state
    /// blocks): a `let`-bound style name, an inline `style { … }` value, or a
    /// `merge` of two styles.
    pub(super) fn resolve_style_expr(&self, value: &Expr) -> Option<StyleDef> {
        match value {
            Expr::Ident(name, _) => self.styles.get(name).cloned(),
            Expr::StyleValue { attrs, states, .. } => Some(StyleDef {
                base: attrs.clone(),
                states: states.clone(),
            }),
            // `a merge b` (RFC-0016): the right style overrides the left, its
            // base attributes overlay last-write-wins, and its state blocks are
            // appended so a later block of the same state wins at resolve time.
            Expr::Merge { left, right, .. } => {
                let mut def = self.resolve_style_expr(left)?;
                let over = self.resolve_style_expr(right)?;
                for a in over.base {
                    override_attr(&mut def.base, a);
                }
                def.states.extend(over.states);
                Some(def)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod validation_attrs_tests {
    use super::*;
    use crate::diagnostics::Span;

    #[test]
    fn stateless_validation_borrows_base_attributes() {
        let span = Span::new(0, 0);
        let base = [Attr {
            name: Symbol::intern("width"),
            axis: None,
            kind: AttrKind::Prop {
                value: Expr::IntLit(12, span),
            },
            span,
        }];
        assert!(matches!(
            attrs_with_states(&base, &[]),
            std::borrow::Cow::Borrowed(_)
        ));
    }
}
