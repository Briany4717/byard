//! Retiring what a discarded subtree owned (RFC-0018, RFC-0026).
//!
//! A route, a `when` branch and a `for` row are lowered lazily, and each lowers
//! into reactive scopes, pools for the `when`/`for`/`NavStack` inside it,
//! lifecycle effects, and the `var`s and functions of the views it calls. The
//! subtree is the unit that goes away: a route when it is popped, a row when the
//! list shrinks a long way, and a branch or a row with state in it as soon as it
//! is gone, since a view that comes back starts again. This is the one place
//! that knows what going away means, so that it is the same for all of them.
//!
//! Nothing is dropped on the spot. A popped screen's `on unmount` still has to
//! run, and it reads the screen's `let`s and the items of its rows, so both are
//! queued here and released by
//! [`release_retired`](Interpreter::release_retired) once the frame's effects
//! have settled. Between the two, a scope is still alive and still answers;
//! after, its id is refused (see [`ScopeId`]) and its slot is free for the next
//! screen.

use super::layout::{ForPool, WhenPool};
use super::navigation::NavPool;
use super::{FnEntry, FnOrigin, Interpreter, RenderNode};
use crate::diagnostics::Span;
use crate::interp::env::{AstId, SignalId};
use crate::interp::reactive::ScopeId;
use crate::parser::ast::Expr;

/// Fewest `for` rows a pool keeps lowered however short its list gets. A list
/// of three that is filtered down to one and back is the common case, and it
/// should not lower its rows again each time.
const FOR_POOL_FLOOR: usize = 16;

/// How far past `max(len, FOR_POOL_FLOOR)` a pool may sit before it is trimmed.
/// A pool is only trimmed after a *drastic* shrink: a list that goes from a
/// thousand rows to a handful gives the rest back, while one that wobbles
/// between 90 and 100 keeps every body it has lowered.
const FOR_POOL_SLACK: usize = 4;

/// What the views lowered in a branch, a row or a screen made for themselves,
/// which goes with it (see [`RenderNode::Owned`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Owned {
    /// Their `var`s.
    pub(super) vars: Vec<SignalId>,
    /// Their functions: the actions a view names, and the callbacks it is given.
    pub(super) fns: Vec<AstId>,
}

impl Owned {
    /// Whether a view here has a `var`, so that coming back is starting again.
    pub(super) fn has_state(&self) -> bool {
        !self.vars.is_empty()
    }
}

/// What retired subtrees left to be released once the frame has settled.
#[derive(Default)]
pub(super) struct Retired {
    /// Scopes whose subtree is gone.
    pub(super) scopes: Vec<ScopeId>,
    /// Lifecycle effects whose node is gone, as indices into the effect slots.
    effects: Vec<usize>,
    /// `on measure` slots whose element is gone.
    measures: Vec<u32>,
    /// The item and position signals of rows that are gone. The signals stay
    /// for the next rows; what they hold is let go.
    pub(super) items: Vec<SignalId>,
    /// The same signals of the rows of a loop that is gone itself: these are
    /// given back.
    rows: Vec<SignalId>,
    /// The other signals whose element or view is gone.
    signals: Vec<SignalId>,
    /// The functions whose view is gone.
    fns: Vec<AstId>,
}

impl Interpreter {
    /// Starts a subtree that goes away as one: what lowering makes from here to
    /// [`end_subtree`](Self::end_subtree) is its own. Returns what the one
    /// around it had made, to give back there.
    pub(super) fn begin_subtree(&mut self) -> Option<Owned> {
        self.ctx.push_scope_tracker();
        self.owning.replace(Owned::default())
    }

    /// Ends the subtree lowered into `nodes`, which take what its views own,
    /// and returns the scopes it opened.
    pub(super) fn end_subtree(
        &mut self,
        outer: Option<Owned>,
        nodes: &mut Vec<RenderNode>,
    ) -> Vec<ScopeId> {
        if let Some(owned) = std::mem::replace(&mut self.owning, outer) {
            self.subtree_state |= owned.has_state();
            if owned.has_state() || !owned.fns.is_empty() {
                nodes.push(RenderNode::Owned(Box::new(owned)));
            }
        }
        self.ctx.pop_scope_tracker()
    }

    /// Keeps a function and returns its id, which is one whose view has gone
    /// when there is any that nothing lowered can name any more.
    pub(super) fn keep_fn(&mut self, entry: FnEntry) -> AstId {
        let rested = self
            .resting_fns
            .front()
            .is_some_and(|&(since, _)| self.action_cache.has_forgotten(since));
        let reused = if rested {
            self.resting_fns.pop_front()
        } else {
            None
        };
        let id = if let Some((_, id)) = reused {
            self.fn_table[id.0 as usize] = entry;
            id
        } else {
            let id = AstId(u32::try_from(self.fn_table.len()).unwrap_or(u32::MAX));
            self.fn_table.push(entry);
            id
        };
        if let Some(owning) = &mut self.owning {
            owning.fns.push(id);
        }
        id
    }

    /// Lets go of a function whose view has gone. Its id is not handed out again
    /// at once: a kept action (see `action_cache`) is told from another by the
    /// names it was lowered among, and one of them may still say this id.
    fn release_fn(&mut self, id: AstId) {
        let nothing = Expr::Block(Vec::new(), Span::new(0, 0));
        self.fn_table[id.0 as usize] = (Vec::new(), nothing, FnOrigin::Function);
        self.pure_fns.remove(&id.0);
        self.fn_types.remove(&id.0);
        self.fn_rets.remove(&id.0);
        self.fn_defaults.remove(&id.0);
        self.fn_cache.forget(id.0);
        self.resting_fns.push_back((self.action_cache.frame(), id));
    }

    /// Queues a discarded subtree: the scopes lowering it opened, and the nodes
    /// themselves, which are walked for the pools and slots they own.
    pub(super) fn retire_subtree(&mut self, scopes: Vec<ScopeId>, nodes: Vec<RenderNode>) {
        self.retired.scopes.extend(scopes);
        self.retire_nodes(nodes);
    }

    /// Walks `nodes` for what they own that is not a scope of their own: the
    /// scopes of the `when` branches and `for` rows lowered under them, the
    /// pools those live in, and the effect and measure slots. A node's own
    /// scopes (its text, its `when` condition) are in the list of whoever lowered
    /// the node, which is why they are not counted again here.
    pub(super) fn retire_nodes(&mut self, nodes: Vec<RenderNode>) {
        for node in nodes {
            self.inspect_forget(&node);
            match node {
                RenderNode::Box {
                    name,
                    uid,
                    children,
                    measure,
                    bound_sig,
                    ..
                } => {
                    // What a control shows of a value it does not write, and how
                    // far a header has collapsed, are signals of the element.
                    // Any other is the `var` it is bound to.
                    if let Some(sig) = bound_sig {
                        if self.controlled.remove(&sig).is_some() || name.as_str() == "ScrollView" {
                            self.retired.signals.push(sig);
                        }
                    }
                    if super::surfaces::is_surface_name(name.as_str()) {
                        self.retire_window(uid);
                    }
                    self.retired.measures.extend(measure);
                    self.retire_nodes(children);
                }
                RenderNode::Overlay { children, .. } => self.retire_nodes(children),
                RenderNode::When { pool, .. } => self.retire_when_pool(pool),
                RenderNode::For { pool, .. } => self.retire_for_pool(pool),
                RenderNode::Nav { pool, .. } => self.retire_nav_pool(pool),
                RenderNode::Effect { index } => self.retired.effects.push(index),
                RenderNode::Owned(owned) => {
                    self.retired.signals.extend(owned.vars);
                    self.retired.fns.extend(owned.fns);
                }
                RenderNode::Native { slot, .. } => {
                    if let Some(mut entry) = self.native_views.get_mut(slot).and_then(Option::take)
                    {
                        // Its persistent textures go with it, on the next
                        // frame (RFC-0069 §10a).
                        self.pending_texture_releases.push(entry.id);
                        entry.view.on_unmount();
                    }
                }
                RenderNode::Platform { slot, .. } => self.retire_platform_view(slot),
                RenderNode::Text { .. }
                | RenderNode::Spacer { .. }
                | RenderNode::Image { .. }
                | RenderNode::Vector { .. }
                | RenderNode::Canvas { .. } => {}
            }
        }
    }

    /// Gives back the signals behind the `window` of the `Window` `uid`.
    fn retire_window(&mut self, uid: u32) {
        self.window_keys.remove(&uid);
        if let Some(at) = self.window_pairs.iter().position(|(u, _)| *u == uid) {
            let (_, (width, height)) = self.window_pairs.swap_remove(at);
            self.retired.signals.extend([width, height]);
        }
        if let Some(at) = self.window_insets.iter().position(|(u, _)| *u == uid) {
            self.retired
                .signals
                .extend(self.window_insets.swap_remove(at).1);
        }
    }

    fn retire_when_pool(&mut self, pool: usize) {
        // The same node can be in a tree more than once (a `content` block that
        // is written twice is spliced twice), and a pool must only be given back
        // once or two owners would be handed the same index.
        if self.free_when_pools.contains(&pool) {
            return;
        }
        let w = &mut self.when_pools[pool];
        let then = w.then.take();
        let els = w.els.take();
        let then_scopes = std::mem::take(&mut w.then_scopes);
        let els_scopes = std::mem::take(&mut w.els_scopes);
        w.then_ast = std::rc::Rc::default();
        w.els_ast = std::rc::Rc::default();
        w.known_views = std::rc::Rc::default();
        w.env_snapshot = None;
        w.slots = None;
        w.last_take = None;
        self.free_when_pools.push(pool);
        self.retired.scopes.extend(then_scopes);
        self.retired.scopes.extend(els_scopes);
        for branch in [then, els].into_iter().flatten() {
            self.retire_nodes(branch);
        }
    }

    fn retire_for_pool(&mut self, pool: usize) {
        if self.free_for_pools.contains(&pool) {
            return;
        }
        let f = &mut self.for_pools[pool];
        let bodies = std::mem::take(&mut f.bodies);
        let slot_scopes = std::mem::take(&mut f.slot_scopes);
        let slots = std::mem::take(&mut f.item_slots);
        f.body = std::rc::Rc::default();
        f.known_views = std::rc::Rc::default();
        f.env_snapshot = None;
        f.slots = None;
        f.len = 0;
        f.leaving_to = 0;
        let recycling = f.recycling.take();
        let keyed = f.keyed.take();
        self.free_for_pools.push(pool);
        // Nothing reads the signals after the rows' `on unmount`, so they are
        // given back then. A keyed `for` has a position signal per row as well,
        // and one its key is read from.
        if let Some(rows) = recycling {
            self.retired.signals.extend(rows.indices);
        }
        if let Some(keyed) = keyed {
            self.retired.signals.push(keyed.key_item);
            self.retired.signals.extend(keyed.index_slots);
            for (item, index) in keyed.spare {
                self.retired.rows.push(item);
                self.retired.signals.push(index);
            }
        }
        self.retired.rows.extend(slots);
        for scopes in slot_scopes {
            self.retired.scopes.extend(scopes);
        }
        for body in bodies {
            self.retire_nodes(body);
        }
    }

    fn retire_nav_pool(&mut self, pool: usize) {
        if self.free_nav_pools.contains(&pool) {
            return;
        }
        let inst = self.nav_pools[pool].inst;
        let (entries, path_sig) = self.nav_pools[pool].vacate();
        self.free_nav_pools.push(pool);
        if let Some(slot) = self.nav_elems.get_mut(pool) {
            *slot = None;
        }
        if self.nav_swipe.is_some_and(|(p, _)| p == pool) {
            self.nav_swipe = None;
        }
        self.nav_targets.retain(|&(_, p)| p != pool);
        // The shared cell is keyed by the signal behind `path:` and stays while
        // that does: a `back` lowered before holds it, and has to read the
        // history of the container that comes back. Another one driven by the
        // same `var` keeps what is in it.
        if let Some(sig) = path_sig
            && !self.nav_pools.iter().any(|p| p.path_signal() == Some(sig))
            && let Some(shared) = self.nav_shared.get(&sig)
        {
            shared.take();
        }
        for entry in entries {
            self.drop_animation_state(entry.body_span, inst);
            self.retire_subtree(entry.scopes, entry.nodes);
        }
    }

    /// Drops recycled rows when a stateless keyed loop switches between
    /// windowed and full keyed mounting so neither path leaks slots or scopes.
    pub(super) fn reset_keyed_transition(
        &mut self,
        pool: usize,
        was_windowed: bool,
        now_windowed: bool,
    ) {
        if self.for_pools[pool].keyed.is_none() || was_windowed == now_windowed {
            return;
        }
        if was_windowed {
            let bodies_len = self.for_pools[pool].bodies.len();
            self.drop_slot_state(pool, 0, bodies_len);
            let f = &mut self.for_pools[pool];
            let bodies = std::mem::take(&mut f.bodies);
            let scopes = std::mem::take(&mut f.slot_scopes);
            let slots = std::mem::take(&mut f.item_slots);
            f.len = 0;
            f.leaving_to = 0;
            if let Some(rows) = &mut f.recycling {
                let indices = std::mem::take(&mut rows.indices);
                self.retired.signals.extend(indices);
                rows.keyed_seq = None;
                rows.unique_rows = None;
            }
            self.retired.rows.extend(slots);
            for (nodes, body_scopes) in bodies.into_iter().zip(scopes) {
                self.retire_subtree(body_scopes, nodes);
            }
        } else {
            self.retire_keyed_rows(pool, 0);
            let f = &mut self.for_pools[pool];
            f.len = 0;
            f.leaving_to = 0;
        }
    }

    /// Gives a `for` pool back its unused bodies after a drastic shrink
    /// (RFC-0018), so a list that went from a thousand rows to one does not keep
    /// nine hundred and ninety-nine lowered bodies for the rest of the run.
    ///
    /// Bounded rather than exact: the pool keeps twice `max(len, 16)` bodies, and
    /// is only trimmed once it holds more than four times that, so a list that
    /// wobbles never lowers a row again. The slot signals stay (the index still
    /// owns its signal, and a pool that grows back reuses it), as do the
    /// animation timelines, which `drop_slot_state` has already dropped for every
    /// row that left.
    pub(super) fn trim_for_pool(&mut self, pool: usize) {
        let f = &self.for_pools[pool];
        // A keyed `for` keeps no spare bodies unless it is recycling a stateless window.
        if f.keyed.is_some()
            && f.recycling
                .as_ref()
                .is_none_or(|rows| rows.window.is_none())
        {
            return;
        }
        let base = f.len.max(f.leaving_to).max(FOR_POOL_FLOOR);
        if f.bodies.len() <= base * FOR_POOL_SLACK {
            return;
        }
        let keep = base * 2;
        let f = &mut self.for_pools[pool];
        let bodies = f.bodies.split_off(keep);
        let slot_scopes = f.slot_scopes.split_off(keep);
        for scopes in slot_scopes {
            self.retired.scopes.extend(scopes);
        }
        for body in bodies {
            self.retire_nodes(body);
        }
    }

    /// Takes a `when` pool index, reusing a retired one before growing.
    pub(super) fn alloc_when_pool(&mut self, pool: WhenPool) -> usize {
        if let Some(index) = self.free_when_pools.pop() {
            self.when_pools[index] = pool;
            index
        } else {
            self.when_pools.push(pool);
            self.when_pools.len() - 1
        }
    }

    /// Takes a `for` pool index, reusing a retired one before growing.
    pub(super) fn alloc_for_pool(&mut self, pool: ForPool) -> usize {
        if let Some(index) = self.free_for_pools.pop() {
            self.for_pools[index] = pool;
            index
        } else {
            self.for_pools.push(pool);
            self.for_pools.len() - 1
        }
    }

    /// Takes a navigation pool index, reusing a retired one before growing.
    /// `nav_elems` is parallel to the pools, so it is reset with the slot.
    pub(super) fn alloc_nav_pool(&mut self, pool: NavPool) -> usize {
        if let Some(index) = self.free_nav_pools.pop() {
            self.nav_pools[index] = pool;
            self.nav_elems[index] = None;
            index
        } else {
            self.nav_pools.push(pool);
            self.nav_elems.push(None);
            self.nav_pools.len() - 1
        }
    }

    /// Releases everything retired since the last call: the scopes (their slots
    /// go back to the arena), and the closures of the effects and `on measure`
    /// slots that belonged to the subtrees, which would otherwise sit in their
    /// tables holding the environment they captured. The items of the rows that
    /// left are let go too, or a list that shrank would keep them alive behind
    /// rows nobody can see: silently, because the scopes that read them are not
    /// on screen to be recomputed, and a row that comes back is written, and so
    /// marked, before it paints. The signals and the functions of what is gone
    /// for good go back to their tables.
    ///
    /// Called once the frame's effects have settled, so a screen's `on unmount`
    /// has run against scopes that were still there.
    pub(super) fn release_retired(&mut self) {
        if self.retired.scopes.is_empty()
            && self.retired.effects.is_empty()
            && self.retired.measures.is_empty()
            && self.retired.items.is_empty()
            && self.retired.rows.is_empty()
            && self.retired.signals.is_empty()
            && self.retired.fns.is_empty()
        {
            return;
        }
        for scope in self.retired.scopes.drain(..) {
            self.ctx.drop_scope(scope);
        }
        for item in self.retired.items.drain(..) {
            self.ctx.reset_signal_silent(item, super::Value::Unit);
        }
        if !self.retired.rows.is_empty() {
            let mut rows = std::mem::take(&mut self.retired.rows);
            self.forget_rows(&rows);
            self.retired.signals.append(&mut rows);
        }
        let mut signals = std::mem::take(&mut self.retired.signals);
        self.kept_forget(&signals);
        for signal in signals.drain(..) {
            self.var_types.remove(&signal);
            self.nav_shared.remove(&signal);
            self.ctx.drop_signal(signal);
        }
        self.retired.signals = signals;
        for id in std::mem::take(&mut self.retired.fns) {
            self.release_fn(id);
        }
        for index in std::mem::take(&mut self.retired.effects) {
            self.release_effect(index);
        }
        for index in std::mem::take(&mut self.retired.measures) {
            if let Some(slot) = self.measures.get_mut(index as usize) {
                slot.action = std::rc::Rc::new(std::cell::RefCell::new(Box::new(|_, _| {})));
            }
        }
    }
}
