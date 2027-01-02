//! Building the layout tree (RFC-0005, RFC-0018, RFC-0032).
//!
//! Each frame the render tree is flattened into the concrete nodes to lay
//! out and paint (a `when` expands to its taken branch, a `for` to its live
//! pooled bodies), the `for` pools are reconciled against their lists, and
//! the result is built into the layout atlas: boxes and their flex style,
//! grids, stacks and windowed lists. The retained path builds the same tree
//! through the same walk, which is what makes it safe to reason about; the
//! state it keeps between frames lives here with the pools it describes.

use std::rc::Rc;

use super::animation::AnimSlot;
use super::instance::MAX_INSTANCE_DEPTH;
use super::navigation::NavPool;
use super::overlay::OverlayLayout;
use super::scroll::WindowSpec;
use super::states::{resolve_state_attrs, viewport_holds};
use super::text_field::FieldLines;
use super::{Interpreter, RenderNode};
use crate::diagnostics::{CompileError, Span};
use crate::interp::env::Value;
use crate::interp::reactive::{ScopeId, Shown, Snapshot};

// A label and a sibling fit inline. Wider containers spill to the heap.
type ChildIds = smallvec::SmallVec<[byard_core::atlas::layout::AtlasNodeId; 2]>;

/// What the element being laid out is a direct child of, where that changes how
/// its attributes are read: a `ZStack` places it in one grid cell, where
/// `align_self` and `grow` mean "fill the stack" (RFC-0059), a `Grid` where its
/// `col` and `row` say, and a `ScrollView` has room for all of its height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Stacked {
    /// Not a direct child of a stack.
    #[default]
    No,
    /// A direct child of a stack.
    Yes,
    /// A direct child of a `Grid`.
    InGrid,
    /// A direct child of a `ScrollView` that scrolls down.
    Scrolled,
}
use crate::parser::ast::{Attr, AttrKind, Expr, Member, StrPart};
use crate::symbol::Symbol;

/// Whether an element is written with a height, or a size to start from, which a
/// column that runs out of room would squeeze.
fn writes_height(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| {
        matches!(a.kind, AttrKind::Prop { .. }) && matches!(a.name.as_str(), "height" | "basis")
    })
}

/// What a container's layout needs to apply its interaction states (RFC-0061):
/// its attributes as written, its `on <state>` blocks, and the signal a value
/// widget is bound to.
#[derive(Clone, Copy)]
pub(super) struct StateSource<'a> {
    pub(super) raw: &'a [Attr],
    pub(super) blocks: &'a [crate::parser::ast::StateBlock],
    pub(super) bound_sig: Option<super::super::env::SignalId>,
}

/// Every `for` pool reachable from `nodes` without leaving them, in any order.
pub(super) fn collect_pools(nodes: &[RenderNode], out: &mut Vec<usize>) {
    for n in nodes {
        match n {
            RenderNode::For { pool, .. } => out.push(*pool),
            RenderNode::Box { children, .. } | RenderNode::Overlay { children, .. } => {
                collect_pools(children, out);
            }
            _ => {}
        }
    }
}

/// A layout node in the order the walk that paints reads them, a parent before its
/// children, and how many of these its subtree takes, itself included.
///
/// The build is what knows how many: a list that builds only the rows in view, a menu the
/// system draws or a screen on its way out are not what their elements would add up to. A
/// walk that leaves a subtree out goes on right after it by this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FlatNode {
    pub(super) id: byard_core::atlas::layout::AtlasNodeId,
    len: u32,
}

impl FlatNode {
    fn leaf(id: byard_core::atlas::layout::AtlasNodeId) -> Self {
        Self { id, len: 1 }
    }

    /// Puts `id` before its children, which are what was built `from` there on. The
    /// atlas makes a parent last, and paint reads it first.
    fn enclose(flat: &mut Vec<Self>, from: usize, id: byard_core::atlas::layout::AtlasNodeId) {
        let len = u32::try_from(flat.len() - from + 1).unwrap_or(u32::MAX);
        flat.insert(from, Self { id, len });
    }

    /// Where what comes after it is, when it is `at`.
    pub(super) fn after(self, at: usize) -> usize {
        at + self.len as usize
    }
}

/// One concrete node produced by expanding `when`/`for`, and the animation slot
/// it belongs to (RFC-0025).
///
/// The slot travels *with the node* rather than being recomputed by each
/// walker, because the expansion is the only place that knows it: after
/// flattening, a row of a `for` is indistinguishable from a node written
/// literally at that position.
#[derive(Clone, Copy)]
pub(crate) struct Concrete<'a> {
    pub(super) node: &'a RenderNode,
    pub(super) slot: super::animation::AnimSlot,
}

/// A borrowed view of the structural-reactivity caches (RFC-0018) and the
/// navigation stacks (RFC-0026), passed through the read-only build/paint phase
/// so `when`/`for`/`NavStack` expand consistently.
#[derive(Clone, Copy)]
pub(super) struct Pools<'a> {
    pub(super) fors: &'a [ForPool],
    pub(super) whens: &'a [WhenPool],
    pub(super) navs: &'a [NavPool],
}

/// What a multi-surface program lends the drawing of one of its surfaces
/// (RFC-0068 §5): the pools, taken out of the interpreter once for every
/// surface the tick draws, and whether this surface's structure moved since it
/// was last drawn. The structure of the whole program was settled before any
/// surface was drawn.
#[derive(Clone, Copy)]
pub(super) struct SharedFrame<'a> {
    pub(super) pools: Pools<'a>,
    pub(super) structure_changed: bool,
}

/// A `when`'s lazily-lowered branch cache (RFC-0018). Each branch's AST is kept
/// and lowered only the first time the condition selects it, then reused, so an
/// untaken (possibly recursive) branch costs nothing until it is actually shown.
pub(super) struct WhenPool {
    /// The binding of the condition, which says which branch is on screen.
    pub(super) cond: ScopeId,
    /// Where the `when` is written: the start of its span in the program,
    /// which a forced branch names it by (`Interpreter::force_when`). `None`
    /// for the `when` a menu makes of its own, which no one wrote.
    pub(super) at: Option<u32>,
    /// The `then` branch AST.
    pub(super) then_ast: Rc<[Member]>,
    /// The `else` branch AST (empty when there is no `else`).
    pub(super) els_ast: Rc<[Member]>,
    /// Source range each branch spans, so a branch that goes away can take its
    /// animation state with it (RFC-0025: an animation lives and dies with its
    /// element). `(then, else)`.
    pub(super) branch_spans: (Span, Span),
    /// Which branch was selected on the previous reconcile, or `None` before the
    /// first one, the edge detector for that unmount.
    pub(super) last_take: Option<bool>,
    /// User-view names in scope at lower time.
    pub(super) known_views: Rc<[String]>,
    /// Instance env captured at lower time (RFC-0019), restored when lowering.
    pub(super) env_snapshot: Option<super::env::Captured>,
    /// The view instance the `when` was written in, so a branch lowered later
    /// belongs to it and not to whatever was being lowered by then.
    pub(super) inst: u32,
    /// The slots of the view instance the `when` was written in (RFC-0062),
    /// put back while a branch is lowered so `content` and the named slots
    /// resolve there as they do outside it.
    pub(super) slots: Option<std::rc::Rc<super::SlotFrame>>,
    /// The contexts provided above the `when` (RFC-0065), put back while a
    /// branch is lowered so an `inject` in it finds them.
    pub(super) ctx: Option<std::rc::Rc<super::CtxNode>>,
    /// The views being expanded where it was written, put back with them.
    pub(super) views: Option<std::rc::Rc<super::instance::ViewChain>>,
    /// The lowered `then` branch, once first taken.
    pub(super) then: Option<Vec<RenderNode>>,
    /// The lowered `else` branch, once first taken.
    pub(super) els: Option<Vec<RenderNode>>,
    /// The reactive scopes lowering `then` opened, retired with the branch.
    pub(super) then_scopes: Vec<ScopeId>,
    /// The reactive scopes lowering `else` opened, retired with the branch.
    pub(super) els_scopes: Vec<ScopeId>,
    /// The branch that has just been left and is kept drawn until its `on
    /// leave` motion settles (RFC-0066 §3): `true` for `then`. `None` for the
    /// common `when`, which has nothing leaving.
    pub(super) leaving: Option<Leaving>,
}

/// A branch of a `when` on its way out (RFC-0066 §3).
#[derive(Clone, Copy)]
pub(super) struct Leaving {
    /// Whether it is the `then` branch.
    pub(super) then: bool,
    /// The render ([`Interpreter::frame_seq`]) it started on: it is not asked
    /// whether it has settled before a frame has drawn it.
    pub(super) since: u64,
}

/// A `for`'s reusable body pool (RFC-0018). Bodies are lowered once per slot and
/// reused across frames; each slot's element value lives in `item_slots[i]`,
/// which the driver rewrites from the current list before painting.
pub(super) struct ForPool {
    /// Present only for a single reusable row in a vertical windowed list.
    pub(super) recycling: Option<Box<super::scroll::RecycledRows>>,
    /// The binding of the list, which says which rows are on screen.
    pub(super) list: ScopeId,
    /// The loop variable name, bound to each slot's signal when lowering a body.
    pub(super) item_var: Symbol,
    /// The optional index variable (`for i, item in …`, RFC-0025). Bound to the
    /// slot's own index as a constant while its body is lowered, a pooled slot
    /// *is* its position, so the index never needs to be reactive.
    pub(super) index_var: Option<Symbol>,
    /// The loop body AST, re-lowered only when the pool grows to a new index.
    pub(super) body: Rc<[Member]>,
    /// User-view names in scope at lower time (for lowering new bodies).
    pub(super) known_views: Rc<[String]>,
    /// The instance env captured at lower time (RFC-0019), restored when lowering
    /// a new body so it resolves against the scope the `for` was written in.
    pub(super) env_snapshot: Option<super::env::Captured>,
    /// The view instance the `for` was written in (see `WhenPool::inst`).
    pub(super) inst: u32,
    /// The slots of the view instance the `for` was written in (see
    /// `WhenPool::slots`).
    pub(super) slots: Option<std::rc::Rc<super::SlotFrame>>,
    /// The contexts provided above the `for` (see `WhenPool::ctx`).
    pub(super) ctx: Option<std::rc::Rc<super::CtxNode>>,
    /// The views being expanded where it was written, put back with them.
    pub(super) views: Option<std::rc::Rc<super::instance::ViewChain>>,
    /// One signal per pooled index, holding that slot's current element value.
    pub(super) item_slots: Vec<super::env::SignalId>,
    /// One lowered body per pooled index. A prefix of `item_slots`: a pool that
    /// shrank a long way drops the bodies it no longer needs (their nodes and
    /// scopes) and keeps the signals, so growing back lowers the rows again
    /// without growing the signal table.
    pub(super) bodies: Vec<Vec<RenderNode>>,
    /// The reactive scopes lowering each body opened (parallel to `bodies`),
    /// retired with the body.
    pub(super) slot_scopes: Vec<Vec<ScopeId>>,
    /// How many bodies are live (painted) this frame, the current list length.
    pub(super) len: usize,
    /// Rows `len..leaving_to` are kept drawn, leaving (RFC-0066 §3); equal to
    /// `len` or less when none are. `since` is the render the rows began to go
    /// on.
    pub(super) leaving_to: usize,
    /// See `leaving_to`.
    pub(super) leaving_since: u64,
    /// What a `for … key` adds (RFC-0068 §4b); `None` for a plain `for`, which
    /// is why a plain `for` pays nothing for it.
    pub(super) keyed: Option<Box<KeyedFor>>,
}

/// A canonical, hashable form of a key, so rows are matched in one pass.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum KeyRepr {
    Int(i64),
    Float(u64),
    Bool(bool),
    Str(String),
    /// A record or a tuple: its fields' keys, in order.
    Seq(Vec<KeyRepr>),
    /// A value with no equality worth matching by: all of them are equal.
    Other,
}

impl KeyRepr {
    pub(super) fn of(v: &Value) -> Self {
        match v {
            Value::Int(n) => Self::Int(*n),
            Value::Float(f) => Self::Float(if *f == 0.0 { 0 } else { f.to_bits() }),
            Value::Bool(b) => Self::Bool(*b),
            Value::Str(s) => Self::Str(s.clone()),
            Value::Record(fields) => Self::Seq(fields.iter().map(|(_, v)| Self::of(v)).collect()),
            Value::Tuple(fields) => Self::Seq(fields.iter().map(|(_, v)| Self::of(v)).collect()),
            Value::List(items) => Self::Seq(items.iter().map(Self::of).collect()),
            _ => Self::Other,
        }
    }
}

/// The state of a keyed `for` (RFC-0068 §4b). Its rows are kept in the pool's
/// arrays in list order, then the rows that are leaving, so everything that
/// walks a pool (paint, hit testing, animation slots) sees what it sees for a
/// plain `for`; only the order of the rows is the list's, not the slots'.
pub(super) struct KeyedFor {
    /// The scratch signal the key expression reads the loop variable from.
    pub(super) key_item: crate::interp::env::SignalId,
    /// The key expression, lowered. Taken out while it runs.
    pub(super) key_fn: Option<super::Lowered>,
    /// Where the key is written, for `DuplicateForKey`.
    pub(super) key_span: Span,
    /// One signal per row holding its position (parallel to `bodies`).
    pub(super) index_slots: Vec<crate::interp::env::SignalId>,
    /// Each row's key (parallel to `bodies`).
    pub(super) keys: Vec<KeyRepr>,
    /// Signals of rows that went, reused by the next rows.
    pub(super) spare: Vec<(crate::interp::env::SignalId, crate::interp::env::SignalId)>,
}

/// What [`Interpreter::render`] remembers between frames so it can decide
/// whether the layout tree may be retained (RFC-0032 §R4).
///
/// Each eligibility check can veto reuse independently. The
/// default answer is always "rebuild": a `None`/`false`/mismatched value takes
/// the full path. New structural mutations that nobody classified therefore
/// fall on the safe side by construction rather than by review.
#[derive(Default)]
pub(super) struct RetainedLayout {
    /// The atlas node ids the last successful build produced, in build order.
    /// Retained rather than local (it was `let flat_ids = Vec::new()` inside
    /// `render`) because the retained path **must reuse the stored ids**:
    /// `next_target_index()` is `nodes_by_index.len()`, so re-deriving them
    /// would silently reassign every id.
    pub(super) flat_ids: Vec<FlatNode>,
    /// Empty storage for the next walk. The last successful sequence must
    /// remain available until the retained build has been checked.
    pub(super) spare_ids: Vec<FlatNode>,
    /// One empty buffer for wide containers. Inline children never take it.
    pub(super) spare_children: Vec<byard_core::atlas::layout::AtlasNodeId>,
    /// Viewport of the last successful build, a resize forces a rebuild.
    pub(super) viewport: Option<(f32, f32)>,
    /// How many overlays and how deep each navigation container was, so an
    /// overlay or route mount/unmount forces a rebuild.
    ///
    /// RFC-0032 §R4 justified this clause by saying those pools do not travel
    /// through `reconcile_structure`. They do: `reconcile_structure` descends
    /// into `RenderNode::Nav` via `reconcile_nav`, and an overlay mounts behind
    /// a `when`. Measured on every case the suite can construct, `shape` and
    /// `structure_changed` reject the same frames, so this is defence in
    /// depth, not the sole guard the RFC described, and it is kept as such: it
    /// is a *deny* clause, and the direction that costs a rebuild is the safe
    /// one. Deleting `structure_changed` leaves the overlay and route tests
    /// green on this clause alone, and vice versa.
    pub(super) shape: Option<(usize, Vec<usize>)>,
    /// Active colour scheme at the last successful build. A flip changes
    /// nearly every resolved value at once, so it forces a rebuild (RFC-0032
    /// §Q6), compared here rather than hooked onto the setter, because
    /// `theme.dark = …`, `bind: theme.dark` and the programmatic setter are
    /// three different write paths into the same signal and a hook would have
    /// to catch all three.
    pub(super) dark: Option<bool>,
    /// Set by [`Interpreter::reload`] and [`Interpreter::set_theme`]; cleared
    /// by the next render, which is forced to be a full one.
    pub(super) invalidated: bool,
}

/// Whether a body writes a `let` of its own (RFC-0061).
fn has_lets(members: &[crate::parser::ast::Member]) -> bool {
    members
        .iter()
        .any(|m| matches!(m, crate::parser::ast::Member::Let { .. }))
}

impl RetainedLayout {
    fn take_children(&mut self, count: usize) -> ChildIds {
        if count <= ChildIds::new().inline_size()
            || self.spare_children.capacity() > count.saturating_mul(4)
        {
            return ChildIds::with_capacity(count);
        }
        let mut ids = ChildIds::from_vec(std::mem::take(&mut self.spare_children));
        ids.reserve_exact(count);
        ids
    }

    fn recycle_children(&mut self, mut ids: ChildIds) {
        // A nested build can return its own buffer while the parent is live.
        if ids.spilled() && ids.capacity() > self.spare_children.capacity() {
            ids.clear();
            self.spare_children = ids.into_vec();
        }
    }
}

/// The leaving group of a `when` pool, as [`AnimSlot::leave`](super::animation::AnimSlot)
/// carries it: odd, so it never meets a `for` pool's.
const fn when_group(pool: usize) -> u32 {
    (pool as u32) * 2 + 1
}

/// The leaving group of a `for` pool (see [`when_group`]).
const fn for_group(pool: usize) -> u32 {
    (pool as u32) * 2 + 2
}

impl ForPool {
    fn row_slot(&self, i: usize, slot: AnimSlot, pool: usize) -> AnimSlot {
        // Nested loops have their own element signals for each outer slot.
        let mut row = self.item_slots.get(i).map_or(slot, |s| AnimSlot {
            row: s.index,
            ..slot
        });
        if i >= self.len && row.leave == 0 {
            row.leave = for_group(pool);
        }
        row
    }
}

/// A single loop of concrete rows already has a flat order in its pool.
pub(super) enum ChildWalk<'a> {
    Rows {
        pool: &'a ForPool,
        index: usize,
        slot: AnimSlot,
        shown: usize,
    },
    Expanded(smallvec::SmallVec<[Concrete<'a>; 2]>),
}

impl<'a> ChildWalk<'a> {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Rows { shown, .. } => *shown,
            Self::Expanded(nodes) => nodes.len(),
        }
    }

    pub(super) fn iter(&self) -> impl ExactSizeIterator<Item = Concrete<'a>> + '_ {
        self.range(0..self.len())
    }

    pub(super) fn visible(
        &self,
        win: WindowSpec,
    ) -> impl ExactSizeIterator<Item = Concrete<'a>> + '_ {
        self.range(win.visible(self.len()))
    }

    fn range(
        &self,
        indices: std::ops::Range<usize>,
    ) -> impl ExactSizeIterator<Item = Concrete<'a>> + '_ {
        indices.map(|i| match self {
            Self::Rows {
                pool, index, slot, ..
            } => {
                let node = &pool.bodies[i][0];
                Concrete {
                    node,
                    slot: AnimSlot {
                        inst: node.inst(),
                        ..pool.row_slot(i, *slot, *index)
                    },
                }
            }
            Self::Expanded(nodes) => nodes[i],
        })
    }
}

/// Whether any element in `nodes`, or in the branches and rows lowered under
/// them, has an `on leave` block (RFC-0066 §3).
fn has_leave_block(nodes: &[RenderNode], pools: &Pools<'_>) -> bool {
    use crate::parser::ast::StyleStateKind;
    let leave = |blocks: &[crate::parser::ast::StateBlock]| {
        blocks
            .iter()
            .any(|b| b.states.contains(&StyleStateKind::Leave))
    };
    nodes.iter().any(|n| match n {
        RenderNode::Box {
            state_blocks,
            children,
            ..
        } => leave(state_blocks) || has_leave_block(children, pools),
        RenderNode::Text { state_blocks, .. }
        | RenderNode::Image { state_blocks, .. }
        | RenderNode::Native { state_blocks, .. }
        | RenderNode::Canvas { state_blocks, .. } => leave(state_blocks),
        RenderNode::Overlay { children, .. } => has_leave_block(children, pools),
        RenderNode::When { pool, .. } => pools.whens.get(*pool).is_some_and(|p| {
            [&p.then, &p.els]
                .into_iter()
                .flatten()
                .any(|b| has_leave_block(b, pools))
        }),
        RenderNode::For { pool, .. } => pools
            .fors
            .get(*pool)
            .is_some_and(|p| p.bodies.iter().any(|b| has_leave_block(b, pools))),
        _ => false,
    })
}

/// Whether a view lowered in `nodes`, or in the branches and rows under them,
/// has local state, including a controlled slider’s pending value.
fn holds_state(nodes: &[RenderNode], app: &Interpreter) -> bool {
    nodes.iter().any(|n| match n {
        RenderNode::Owned(owned) => owned.has_state(),
        RenderNode::Nav { .. } => true,
        // A slider remembers the last value proposed until the source
        // changes. A new mount starts from the source, even for the same key.
        RenderNode::Box {
            name,
            bound_sig: Some(sig),
            ..
        } if name.as_str() == "Slider" && app.controlled.contains_key(sig) => true,
        RenderNode::Box { children, .. } | RenderNode::Overlay { children, .. } => {
            holds_state(children, app)
        }
        RenderNode::When { pool, .. } => app.when_pools.get(*pool).is_some_and(|p| {
            [&p.then, &p.els]
                .into_iter()
                .flatten()
                .any(|b| holds_state(b, app))
        }),
        RenderNode::For { pool, .. } => app
            .for_pools
            .get(*pool)
            .is_some_and(|p| p.bodies.iter().any(|b| holds_state(b, app))),
        _ => false,
    })
}

impl Interpreter {
    /// The structural shape a retained build must match (RFC-0032 §R4): how
    /// many overlays are mounted, and how deep / how many screens live each
    /// navigation container holds.
    ///
    /// Overlay mount/unmount and route push/pop change the node sequence
    /// without ever travelling through `reconcile_structure`, they are pools
    /// of their own, so they need their own clause rather than being covered
    /// by the structural signal that already exists.
    pub(super) fn layout_shape(overlays: usize, pools: Pools<'_>) -> (usize, Vec<usize>) {
        let navs = pools
            .navs
            .iter()
            .flat_map(|p| [p.entries.len(), p.live.len()])
            .collect();
        (overlays, navs)
    }

    /// Builds this frame's layout tree into the atlas and returns
    /// `(main container, render root)`, or `None` when there is nothing to lay
    /// out.
    ///
    /// Called with the atlas either freshly [`clear`](byard_core::atlas::LayoutAtlas::clear)ed
    /// (full path) or opened for a retained build, the walk is **identical**
    /// either way, which is the property that makes the retained path safe to
    /// reason about: there is no second implementation to drift.
    pub(super) fn build_layout_pass<'a>(
        &mut self,
        tree: &'a [RenderNode],
        pools: Pools<'a>,
        viewport: (f32, f32),
        flat_ids: &mut Vec<FlatNode>,
        overlays: &[(&'a RenderNode, AnimSlot)],
        overlay_layouts: &mut Vec<OverlayLayout<'a>>,
    ) -> Option<(
        Option<byard_core::atlas::layout::AtlasNodeId>,
        byard_core::atlas::layout::AtlasNodeId,
    )> {
        let root_size = (Some(viewport.0), Some(viewport.1));
        self.build_layout_pass_sized(
            tree,
            pools,
            viewport,
            root_size,
            flat_ids,
            overlays,
            overlay_layouts,
        )
    }

    /// [`build_layout_pass`](Self::build_layout_pass) with the main container's
    /// own size given: `None` on an axis lets it take its content's (how a
    /// panel measures itself, RFC-0068 §3).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_layout_pass_sized<'a>(
        &mut self,
        tree: &'a [RenderNode],
        pools: Pools<'a>,
        viewport: (f32, f32),
        root_size: (Option<f32>, Option<f32>),
        flat_ids: &mut Vec<FlatNode>,
        overlays: &[(&'a RenderNode, AnimSlot)],
        overlay_layouts: &mut Vec<OverlayLayout<'a>>,
    ) -> Option<(
        Option<byard_core::atlas::layout::AtlasNodeId>,
        byard_core::atlas::layout::AtlasNodeId,
    )> {
        byard_core::profile_scope!(
            "interp.build_layout",
            byard_core::telemetry::ScopeKind::Interpreter
        );
        let (width, height) = viewport;
        // Refilled by this walk (RFC-0038). Cleared rather than appended to,
        // because a retained build that rolls back runs the walk twice and the
        // second run is the one that describes the frame.
        self.measure_targets.clear();
        self.elem_uids.clear();
        self.elem_value_states.clear();
        if let Some(log) = &mut self.layout_records {
            log.restart();
        }
        // Expand reactive `when`/`for` at the root, then build each concrete node.
        let root_children = self.build_children(tree, pools, flat_ids);

        for &(ov, slot) in overlays {
            if let Some(layout) = self.build_overlay_layout(ov, slot, pools) {
                overlay_layouts.push(layout);
            }
        }

        // The main content container (viewport-sized, column). `None` when the
        // whole view is nothing but overlays.
        let main_id = if root_children.is_empty() {
            None
        } else {
            let root_style =
                byard_core::atlas::layout::ContainerStyle::new(root_size.0, root_size.1)
                    .with_direction(byard_core::atlas::layout::FlexDir::Column);
            self.atlas.add_container(root_style, &root_children).ok()
        };

        self.retained.recycle_children(root_children);

        // The render root: with no overlay it is the main container itself (the
        // pre-RFC-0017 shape, unchanged). With overlays it is a super-root
        // holding the main content plus each overlay wrapper as an absolute
        // sibling that neither displaces nor is displaced by the main tree.
        let root_id = if overlay_layouts.is_empty() {
            main_id
        } else {
            let mut super_children = Vec::new();
            if let Some(m) = main_id {
                super_children.push(m);
            }
            for ol in overlay_layouts.iter() {
                super_children.push(ol.wrapper_id);
            }
            let super_style =
                byard_core::atlas::layout::ContainerStyle::new(Some(width), Some(height))
                    .with_direction(byard_core::atlas::layout::FlexDir::Column);
            self.atlas.add_container(super_style, &super_children).ok()
        };

        // Set while the atlas is still `Building`, on the retained path
        // `end_retained_build` flips it to `Computed` immediately afterwards,
        // and `set_root` refuses to run in that state.
        let root = root_id?;
        self.atlas.set_root(root).ok()?;
        Some((main_id, root))
    }

    /// Flattens a node slice into the concrete nodes to lay out/paint this frame
    /// (RFC-0018 structural reactivity): a `When` expands to its taken branch
    /// (condition re-read live), a `For` to its live pooled bodies, recursively.
    /// A concrete node (`Box`/`Text`/…) passes through unchanged, its *own*
    /// children are expanded when it is built/walked, not here. Build, paint
    /// and overlay collection all funnel through this one function, so they agree on
    /// the exact node sequence and the flat-id cursor stays aligned.
    pub(super) fn expand_concrete<'a>(
        &self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
    ) -> ChildWalk<'a> {
        self.child_walk(nodes, pools, self.anim_slot)
    }

    /// Materialize a flat list for consumers that need a slice, with the enclosing animation
    /// slot passed explicitly, so a `for` can stamp its rows with theirs.
    ///
    /// A node passes through carrying whatever slot it inherited; a `for` body
    /// replaces it with that slot's own element signal. `when` is transparent,
    /// a branch is not an instance, it is the same one under a condition.
    pub(super) fn expand_concrete_in<'a>(
        &self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
        slot: AnimSlot,
    ) -> smallvec::SmallVec<[Concrete<'a>; 2]> {
        // Keep a label and its sibling inline on the common two-child path.
        let mut out = smallvec::SmallVec::with_capacity(nodes.len());
        self.append_concrete(nodes, pools, slot, &mut out);
        out
    }

    pub(super) fn child_walk<'a>(
        &self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
        slot: AnimSlot,
    ) -> ChildWalk<'a> {
        if let [RenderNode::For { pool, list }] = nodes
            && let Some(rows) = pools.fors.get(*pool)
        {
            let shown = rows.len.max(rows.leaving_to).min(rows.bodies.len());
            // Mixed or conditional bodies still need recursive expansion.
            if shown > 2
                && rows.bodies[..shown].iter().all(|body| {
                    matches!(
                        body.as_slice(),
                        [RenderNode::Box { .. } | RenderNode::Text { .. }]
                            | [
                                RenderNode::Box { .. } | RenderNode::Text { .. },
                                RenderNode::Owned(_)
                            ]
                    )
                })
            {
                self.ctx.note_scope_read(*list);
                return ChildWalk::Rows {
                    pool: rows,
                    index: *pool,
                    slot,
                    shown,
                };
            }
        }
        ChildWalk::Expanded(self.expand_concrete_in(nodes, pools, slot))
    }

    // Flatten directly into the caller's sequence. A branch or row inherits
    // its own animation slot but needs no intermediate list of children.
    fn append_concrete<'a>(
        &self,
        nodes: &'a [RenderNode],
        pools: Pools<'a>,
        slot: AnimSlot,
        out: &mut smallvec::SmallVec<[Concrete<'a>; 2]>,
    ) {
        for n in nodes {
            match n {
                RenderNode::When { cond, pool } => {
                    let take = self.when_take(*cond, pools.whens.get(*pool).and_then(|p| p.at));
                    // The taken branch was lowered by `reconcile_structure`; an
                    // as-yet-unselected branch is `None` and expands to nothing.
                    if let Some(p) = pools.whens.get(*pool) {
                        // RFC-0066: the branch that has just gone is still
                        // drawn, inert, until its motion settles.
                        if let Some(gone) = p.leaving.filter(|l| l.then != take) {
                            let branch = if gone.then {
                                p.then.as_ref()
                            } else {
                                p.els.as_ref()
                            };
                            if let Some(branch) = branch {
                                let at = if slot.leave == 0 {
                                    AnimSlot {
                                        leave: when_group(*pool),
                                        ..slot
                                    }
                                } else {
                                    slot
                                };
                                self.append_concrete(branch, pools, at, out);
                            }
                        }
                        let branch = if take {
                            p.then.as_ref()
                        } else {
                            p.els.as_ref()
                        };
                        if let Some(branch) = branch {
                            self.append_concrete(branch, pools, slot, out);
                        }
                    }
                }
                RenderNode::For { pool, list } => {
                    // A surface that draws these rows depends on the list that
                    // made them (RFC-0068 §5); nothing records it for any
                    // other program.
                    self.ctx.note_scope_read(*list);
                    if let Some(p) = pools.fors.get(*pool) {
                        // RFC-0066: rows past the list's end that are still
                        // going are drawn after the live ones.
                        let shown = p.len.max(p.leaving_to).min(p.bodies.len());
                        // A repeated concrete row usually contributes one node.
                        // Reserve for the mounted rows only. Conditional bodies
                        // can all be hidden, so let those grow on demand.
                        if shown > 0
                            && matches!(
                                p.bodies[0].as_slice(),
                                [RenderNode::Box { .. } | RenderNode::Text { .. }]
                            )
                        {
                            out.reserve(shown);
                        }
                        for (i, body) in p.bodies.iter().take(shown).enumerate() {
                            let row = p.row_slot(i, slot, *pool);
                            self.append_concrete(body, pools, row, out);
                        }
                    }
                }
                // An effect has no pixels and no layout box, so it is dropped
                // *here*, before anything downstream can count it. Giving it a
                // 0x0 leaf instead (the `Overlay` shape) would put it in the
                // flat-id sequence, which is the RFC-0032 retained path's
                // identity, for a node that can never draw.
                RenderNode::Effect { .. } | RenderNode::Owned(_) => {}
                other => out.push(Concrete {
                    node: other,
                    slot: AnimSlot {
                        inst: other.inst(),
                        ..slot
                    },
                }),
            }
        }
    }

    /// Lowers, once and offline, every branch that lowering leaves for later:
    /// both arms of every `when`, a body of every `for` (with an element that
    /// has no value yet), and every `route`/`tab` of every navigation
    /// container, nested ones included. What `byard check` runs after
    /// rendering the view, so a diagnostic that lowering raises is raised for
    /// code that is not on screen at the start either: a tab that is not the
    /// active one, a route the initial path does not match, a `when` that
    /// starts false, a list that has not loaded.
    ///
    /// Runtime lowering stays lazy and never calls this. Each distinct body is
    /// lowered once (a recursive view lowers its body once, not without end),
    /// and nothing is mounted: the result of lowering is dropped, only its
    /// diagnostics and the pools it registers are kept.
    pub fn lower_every_branch(&mut self) {
        use std::hash::{Hash, Hasher};
        let mut seen = std::collections::HashSet::<u64>::new();
        let mut key = |tag: &str, body: &dyn std::fmt::Debug| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            tag.hash(&mut h);
            format!("{body:?}").hash(&mut h);
            seen.insert(h.finish())
        };
        // Pools appear while others are lowered; sweep until a sweep finds
        // nothing new. `seen` is what makes that end.
        loop {
            let mut changed = false;
            let mut i = 0;
            while i < self.when_pools.len() {
                for take in [true, false] {
                    let (lowered, ast) = if take {
                        (
                            self.when_pools[i].then.is_some(),
                            &self.when_pools[i].then_ast,
                        )
                    } else {
                        (
                            self.when_pools[i].els.is_some(),
                            &self.when_pools[i].els_ast,
                        )
                    };
                    if lowered || ast.is_empty() || !key(if take { "then" } else { "else" }, ast) {
                        continue;
                    }
                    let (nodes, scopes) = self.lower_when_branch(i, take);
                    if take {
                        self.when_pools[i].then = Some(nodes);
                        self.when_pools[i].then_scopes = scopes;
                    } else {
                        self.when_pools[i].els = Some(nodes);
                        self.when_pools[i].els_scopes = scopes;
                    }
                    changed = true;
                }
                i += 1;
            }
            let mut i = 0;
            while i < self.for_pools.len() {
                let p = &self.for_pools[i];
                if p.bodies.is_empty() && key("for", &(&p.item_var, &p.index_var, &p.body)) {
                    let slot = self.ctx.create_signal(Value::Unit);
                    let index_slot = self.for_pools[i]
                        .keyed
                        .is_some()
                        .then(|| self.ctx.create_signal(Value::Int(0)));
                    let (nodes, scopes) = self.lower_for_body(i, slot, index_slot, None);
                    // Held as the pool's one pooled body, with `len` still 0:
                    // it is never drawn, and the nested pools it registered
                    // stay reachable for the next sweep.
                    self.for_pools[i].item_slots.push(slot);
                    self.for_pools[i].bodies.push(nodes);
                    self.for_pools[i].slot_scopes.push(scopes);
                    changed = true;
                }
                i += 1;
            }
            let mut i = 0;
            while i < self.nav_pools.len() {
                for route in 0..self.nav_route_count(i) {
                    let print = self.nav_route_fingerprint(i, route);
                    if key("route", &print) {
                        self.lower_route_offline(i, route);
                        changed = true;
                    }
                }
                i += 1;
            }
            if !changed {
                break;
            }
        }
    }

    /// Lowers the members of a `for` or `when` body, or of a slot's block
    /// (RFC-0061): its `let`s are defined first, in the body's own scope, so
    /// the elements read them; then the body is lowered as a scope of its own,
    /// with its `as` names declared
    /// before any element reads them (RFC-0062; a `when` branch and a slot's
    /// block reuse the ones their enclosing scope declared for them). A view body defines its `let`s
    /// when the view is instantiated, which is why this is not in
    /// [`lower_members`](Self::lower_members).
    pub(super) fn lower_body_members(
        &mut self,
        members: &[crate::parser::ast::Member],
        known_views: &[&str],
        reuse_names: bool,
    ) -> Vec<RenderNode> {
        for m in members {
            if matches!(m, crate::parser::ast::Member::Let { .. }) {
                self.eval_member(m);
            }
        }
        self.declare_state_names(members, reuse_names, None);
        self.lower_members(members, known_views)
    }

    /// Lowers one branch of a `when` pool from its AST and the environment
    /// captured where the `when` was written, returning the nodes and the
    /// reactive scopes lowering opened. The one place a branch is lowered, so
    /// the render-time reconcile and the offline
    /// [`lower_every_branch`](Self::lower_every_branch) (`byard check`) cannot
    /// disagree about what a branch means.
    pub(super) fn lower_when_branch(
        &mut self,
        pool: usize,
        take: bool,
    ) -> (Vec<RenderNode>, Vec<ScopeId>) {
        let ast = if take {
            self.when_pools[pool].then_ast.clone()
        } else {
            self.when_pools[pool].els_ast.clone()
        };
        let known = self.when_pools[pool].known_views.clone();
        let env_snap = &self.when_pools[pool].env_snapshot;
        let env_base = self.env.len();
        self.env.restore(env_snap.as_ref());
        let known_refs: Vec<&str> = known.iter().map(String::as_str).collect();
        // A branch lowered here is lowered *away from where it was written*:
        // the scope it belongs to exists only as the snapshot just pushed, and
        // it is truncated again below. Anything inside the branch that resolves
        // later, an event action, an animated attribute reading the row it
        // belongs to, a nested `for`/`when` pool, has to capture that scope
        // now, or it will look for the row in an environment that no longer
        // has one.
        // A `let` in the branch has to be captured by the elements that read
        // it (RFC-0061), which they only do while the scope counts as restored.
        let restored = env_snap.is_some() || has_lets(&ast);
        self.restored_depth += u32::from(restored);
        let enclosing = std::mem::replace(&mut self.cur_inst, self.when_pools[pool].inst);
        let slots = self.when_pools[pool].slots.clone();
        let pushed = slots.is_some();
        if let Some(frame) = slots {
            self.slot_stack.push(frame);
        }
        let outer_ctx = std::mem::replace(&mut self.ctx_chain, self.when_pools[pool].ctx.clone());
        let outer_views = std::mem::replace(&mut self.views, self.when_pools[pool].views.clone());
        // What the branch opens is recorded, so a route popped with this `when`
        // in it can retire it.
        let outer_owning = self.begin_subtree();
        let path = self.inspect_enter_branch(pool, take);
        let mut nodes = self.lower_body_members(&ast, &known_refs, true);
        self.inspect_restore(path);
        let scopes = self.end_subtree(outer_owning, &mut nodes);
        self.ctx
            .shown_while(&scopes, self.when_pools[pool].cond, Shown::Branch(take));
        if pushed {
            self.slot_stack.pop();
        }
        self.ctx_chain = outer_ctx;
        self.views = outer_views;
        self.restored_depth -= u32::from(restored);
        self.cur_inst = enclosing;
        self.env.truncate(env_base);
        (nodes, scopes)
    }

    /// Lowers the next body of a `for` pool (index `bodies.len()`), reading its
    /// element from `slot`. Shared with the offline pass, like
    /// [`lower_when_branch`](Self::lower_when_branch). `keyed_row` is the
    /// inspect hash of a keyed row's key (RFC-0077 §2: a keyed row is named
    /// by its key, a plain row by its position); `None` for a plain row.
    pub(super) fn lower_for_body(
        &mut self,
        pool: usize,
        slot: crate::interp::env::SignalId,
        index_slot: Option<crate::interp::env::SignalId>,
        keyed_row: Option<u64>,
    ) -> (Vec<RenderNode>, Vec<ScopeId>) {
        // Clone the lowering inputs out first so the borrow on `self.for_pools`
        // is released before `lower_members` (which may append *nested* pools).
        let item_var = self.for_pools[pool].item_var.clone();
        let index_var = self.for_pools[pool].index_var.clone();
        let at = self.for_pools[pool].bodies.len();
        #[allow(clippy::cast_possible_wrap)]
        let slot_index = at as i64;
        let body_ast = self.for_pools[pool].body.clone();
        let known = self.for_pools[pool].known_views.clone();
        let env_base = self.env.len();
        self.env.restore(self.for_pools[pool].env_snapshot.as_ref());
        self.env.push(item_var, Value::Signal(slot));
        if let Some(index_var) = index_var {
            // A keyed row's position moves with the list, so it is a signal;
            // a plain row *is* its position, so it is a constant.
            self.env.push(
                index_var,
                index_slot.map_or(Value::Int(slot_index), Value::Signal),
            );
        }
        let known_refs: Vec<&str> = known.iter().map(String::as_str).collect();
        // Mark that we are lowering inside a `for` body so any event action
        // captures the element in its env snapshot (the binding is truncated
        // below before render, RFC-0027).
        self.for_depth += 1;
        let enclosing = std::mem::replace(&mut self.cur_inst, self.for_pools[pool].inst);
        let slots = self.for_pools[pool].slots.clone();
        let pushed = slots.is_some();
        if let Some(frame) = slots {
            self.slot_stack.push(frame);
        }
        let outer_ctx = std::mem::replace(&mut self.ctx_chain, self.for_pools[pool].ctx.clone());
        let outer_views = std::mem::replace(&mut self.views, self.for_pools[pool].views.clone());
        let outer_owning = self.begin_subtree();
        let path = self.inspect_enter_row(pool, keyed_row, at);
        let mut body_nodes = self.lower_body_members(&body_ast, &known_refs, false);
        self.inspect_restore(path);
        self.inspect_mark_row(pool, at, &body_nodes);
        let scopes = self.end_subtree(outer_owning, &mut body_nodes);
        self.ctx
            .shown_while(&scopes, self.for_pools[pool].list, Shown::Row(at));
        if pushed {
            self.slot_stack.pop();
        }
        self.ctx_chain = outer_ctx;
        self.views = outer_views;
        self.for_depth -= 1;
        self.cur_inst = enclosing;
        self.env.truncate(env_base);
        (body_nodes, scopes)
    }

    /// Reconciles the reactive `for` pools before the paint walk (RFC-0018,
    /// coarse D7): reads each live `for`'s list, grows its pool to the list length
    /// (lowering a body the first time an index is needed), rewrites each slot's
    /// element signal, and records the live count. Returns `true` if any slot or
    /// pool changed, so the caller re-pulls to project the new values. Descends
    /// through `when` (taken branch) and `for` (live bodies) so nested loops
    /// reconcile too.
    pub(super) fn reconcile_structure(&mut self, nodes: &[RenderNode], depth: u32) -> bool {
        // Bound the reconcile recursion: a guarded recursion whose guard never
        // terminates (`when go { Recurse() }` with `go` always true) lowers a new
        // level each descent, so cap it here, the same role `instance_depth`
        // plays at lower time (RFC-0007 §4), but for the reconcile-time expansion.
        // Truncate with a diagnostic rather than overflow the stack (D4: never a
        // silent failure); dedup so a re-render doesn't spam the error list.
        if depth >= MAX_INSTANCE_DEPTH {
            let already = self
                .errors
                .iter()
                .any(|e| matches!(e, CompileError::RecursiveView { .. }));
            if !already {
                self.errors.push(CompileError::RecursiveView {
                    span: crate::diagnostics::Span::new(0, 0),
                    path: format!(
                        "(reactive `when`/`for` recursion exceeded {MAX_INSTANCE_DEPTH})"
                    ),
                });
            }
            return false;
        }
        let mut dirtied = false;
        for n in nodes {
            match n {
                RenderNode::When { cond, pool } => {
                    self.ctx.compute_first(*cond);
                    let take = self.when_take(*cond, self.when_pools.get(*pool).and_then(|p| p.at));
                    // RFC-0025: an animation lives and dies with its element, so a
                    // branch that has just been unmounted drops its animation
                    // state, a spinner that comes back starts its turn again
                    // rather than resuming a stale phase. (This is the opposite of
                    // §2's *offscreen* rule, where the element is still mounted and
                    // must resume exactly where it paused.)
                    let previous = self.when_pools[*pool].last_take;
                    if previous.is_some_and(|was| was != take) {
                        let (then_span, els_span) = self.when_pools[*pool].branch_spans;
                        let gone = if take { els_span } else { then_span };
                        // RFC-0066: a branch with an `on leave` stays drawn,
                        // inert, until its motion settles, and its animations
                        // go then and not now.
                        if self.state_uses.leave && self.branch_leaves(*pool, !take) {
                            self.when_pools[*pool].leaving = Some(Leaving {
                                then: !take,
                                since: self.frame_seq,
                            });
                        } else {
                            self.drop_animation_state(gone, self.when_pools[*pool].inst);
                            self.retire_branch_with_state(*pool, !take);
                        }
                        dirtied = true;
                    }
                    self.when_pools[*pool].last_take = Some(take);
                    if let Some(l) = self.when_pools[*pool].leaving {
                        if l.then == take {
                            // Shown again before it was gone: it comes back
                            // from where it is, as the same elements.
                            self.when_pools[*pool].leaving = None;
                            dirtied = true;
                        } else if self.frame_seq > l.since
                            && !self.leave_busy_prev.contains(&when_group(*pool))
                        {
                            self.when_pools[*pool].leaving = None;
                            let (then_span, els_span) = self.when_pools[*pool].branch_spans;
                            let gone = if l.then { then_span } else { els_span };
                            self.drop_animation_state(gone, self.when_pools[*pool].inst);
                            self.retire_branch_with_state(*pool, l.then);
                            dirtied = true;
                        }
                    }
                    // Lazily lower the taken branch on first selection (so an
                    // untaken recursive branch never lowers), then descend into it
                    // to reconcile any nested `when`/`for`.
                    let already = if take {
                        self.when_pools[*pool].then.is_some()
                    } else {
                        self.when_pools[*pool].els.is_some()
                    };
                    if !already {
                        let (nodes, scopes) = self.lower_when_branch(*pool, take);
                        if take {
                            self.when_pools[*pool].then = Some(nodes);
                            self.when_pools[*pool].then_scopes = scopes;
                        } else {
                            self.when_pools[*pool].els = Some(nodes);
                            self.when_pools[*pool].els_scopes = scopes;
                        }
                        dirtied = true;
                    }
                    // Descend into the (now-lowered) taken branch. Take it out to
                    // avoid aliasing `self.when_pools` during nested reconcile.
                    let branch = if take {
                        self.when_pools[*pool].then.take()
                    } else {
                        self.when_pools[*pool].els.take()
                    };
                    if let Some(branch) = branch {
                        dirtied |= self.reconcile_structure(&branch, depth + 1);
                        if take {
                            self.when_pools[*pool].then = Some(branch);
                        } else {
                            self.when_pools[*pool].els = Some(branch);
                        }
                    }
                }
                RenderNode::For { pool, list } => {
                    self.ctx.compute_first(*list);
                    let mut items = self.changed_rows(*pool, *list);
                    let recycled_window = self.for_pools[*pool]
                        .recycling
                        .as_ref()
                        .is_some_and(|r| r.window.is_some());
                    if self.for_pools[*pool].keyed.is_some() && !recycled_window {
                        dirtied |= self.reconcile_keyed_for(*pool, items.as_deref_mut());
                        let live = self.for_pools[*pool].len;
                        let bodies = std::mem::take(&mut self.for_pools[*pool].bodies);
                        for body in bodies.iter().take(live) {
                            dirtied |= self.reconcile_structure(body, depth + 1);
                        }
                        self.for_pools[*pool].bodies = bodies;
                        continue;
                    }
                    let new_len = items.as_ref().map_or(self.for_pools[*pool].len, Vec::len);
                    // Grow the pool: lower one body per newly-needed index, each
                    // reading its element from a fresh per-slot signal.
                    while self.for_pools[*pool].bodies.len() < new_len {
                        // A slot signal outlives its body (see `trim_for_pool`),
                        // so growing back after a shrink takes the one the index
                        // had rather than adding another to the signal table.
                        let reused = self.for_pools[*pool]
                            .item_slots
                            .get(self.for_pools[*pool].bodies.len())
                            .copied();
                        let slot = reused.unwrap_or_else(|| self.ctx.create_signal(Value::Unit));
                        let index = self.recycled_index(*pool);
                        let (body_nodes, scopes) = self.lower_for_body(*pool, slot, index, None);
                        // Index `*pool` is still valid (nested lowering only
                        // appended higher indices).
                        if reused.is_none() {
                            self.for_pools[*pool].item_slots.push(slot);
                        }
                        self.for_pools[*pool].bodies.push(body_nodes);
                        self.for_pools[*pool].slot_scopes.push(scopes);
                        dirtied = true;
                    }
                    // Update each live slot's element value (value-deduped).
                    for (i, item) in items.into_iter().flatten().enumerate() {
                        let slot = self.for_pools[*pool].item_slots[i];
                        dirtied |= self.ctx.update_row(slot, item);
                    }
                    // RFC-0025: an animation lives and dies with its element,
                    // so a row that just left the list drops its state, a
                    // re-grown row starts fresh rather than resuming a stale
                    // timeline. The pool keeps a row's lowered nodes and its
                    // element signal for the next occupant of index `i` (up to
                    // the bound in `trim_for_pool`), which is exactly why the
                    // state has to be dropped explicitly: it would otherwise be
                    // waiting there for the next occupant.
                    let previous_len = self.for_pools[*pool].len;
                    if new_len < previous_len {
                        // RFC-0066: rows with an `on leave` are drawn, inert,
                        // until their motion settles; their state goes then.
                        if self.state_uses.leave && self.rows_leave(*pool, new_len, previous_len) {
                            for &slot in &self.for_pools[*pool].item_slots[new_len..previous_len] {
                                self.ctx.detach_row(slot);
                            }
                            let seq = self.frame_seq;
                            let f = &mut self.for_pools[*pool];
                            if f.leaving_to <= previous_len {
                                f.leaving_since = seq;
                            }
                            f.leaving_to = f.leaving_to.max(previous_len);
                        } else {
                            self.drop_slot_state(*pool, new_len, previous_len);
                            self.retire_rows_with_state(*pool, new_len);
                        }
                        dirtied = true;
                    }
                    self.for_pools[*pool].len = new_len;
                    {
                        let f = &mut self.for_pools[*pool];
                        if f.leaving_to < new_len {
                            f.leaving_to = new_len;
                        }
                    }
                    if self.for_pools[*pool].leaving_to > new_len
                        && self.frame_seq > self.for_pools[*pool].leaving_since
                        && !self.leave_busy_prev.contains(&for_group(*pool))
                    {
                        let to = self.for_pools[*pool].leaving_to;
                        self.for_pools[*pool].leaving_to = new_len;
                        self.drop_slot_state(*pool, new_len, to);
                        self.retire_rows_with_state(*pool, new_len);
                        dirtied = true;
                    }
                    self.trim_for_pool(*pool);
                    // Reconcile nested loops inside the live bodies. Take the
                    // bodies out so nested growth (which mutates `self.for_pools`)
                    // can't alias this pool's own vector.
                    let bodies = std::mem::take(&mut self.for_pools[*pool].bodies);
                    for body in bodies.iter().take(new_len) {
                        dirtied |= self.reconcile_structure(body, depth + 1);
                    }
                    self.for_pools[*pool].bodies = bodies;
                }
                // RFC-0026: reconcile the navigation state, advance the
                // transition, and descend into whichever screens are live.
                RenderNode::Nav { pool, path } => {
                    dirtied |= self.reconcile_nav(*pool, *path, depth);
                }
                RenderNode::Box {
                    name,
                    children,
                    uid,
                    attrs,
                    env_snapshot,
                    ..
                } => {
                    if name.as_str() == "ScrollView" {
                        dirtied |=
                            self.prepare_row_window(*uid, attrs, children, env_snapshot.as_ref());
                    }
                    let moved = self.reconcile_structure(children, depth + 1);
                    // RFC-0068 §5: a window whose own structure moved has to be
                    // drawn again, and only that one. A single-surface program
                    // has no surfaces to ask.
                    if moved
                        && self.surfaces.is_some()
                        && super::surfaces::is_surface_name(name.as_str())
                    {
                        self.surface_structure_moved(*uid);
                    }
                    dirtied |= moved;
                }
                RenderNode::Overlay { children, .. } => {
                    dirtied |= self.reconcile_structure(children, depth + 1);
                }
                // Being reached by this walk *is* being mounted (RFC-0028
                // §4b); `settle_effects` reads the marks once the walk has
                // reached its fixpoint.
                RenderNode::Effect { index } => self.mark_effect_seen(*index),
                _ => {}
            }
        }
        dirtied
    }

    /// Compare in place before allocating a change set. A record can stay
    /// in the projected list while new bodies are lowered and keys evaluated.
    fn changed_rows(&self, pool: usize, list: ScopeId) -> Option<Vec<Snapshot>> {
        use std::borrow::Cow;
        let f = &self.for_pools[pool];
        let snapshot = self.ctx.binding_snapshot(list);
        let mut start = 0;
        let rows: Cow<'_, [Value]> = match snapshot.map(Snapshot::value) {
            Some(Value::List(items)) => {
                if let Some(r) = f.recycling.as_ref()
                    && let Some(w) = r.window
                {
                    if let Some(unique) = r.unique_rows.as_deref() {
                        let end = w.end.min(unique.len());
                        let start_idx = w.start.min(end);
                        let slice = &unique[start_idx..end];
                        let same = f.len == slice.len()
                            && f.item_slots.len() >= f.len
                            && f.item_slots.iter().zip(slice.iter()).all(|(&slot, &idx)| {
                                items
                                    .get(idx)
                                    .is_some_and(|item| self.ctx.row_is_current(slot, item))
                            });
                        if same {
                            return None;
                        }
                        return Some(match snapshot {
                            Some(Snapshot::List(list)) => slice
                                .iter()
                                .filter_map(|&idx| {
                                    items.get(idx)?;
                                    Some(Snapshot::Row(Rc::clone(list), idx))
                                })
                                .collect(),
                            _ => Vec::new(),
                        });
                    }
                    start = w.start;
                    Cow::Borrowed(&items[w.start..w.end])
                } else {
                    Cow::Borrowed(items)
                }
            }
            Some(Value::Set(set)) => Cow::Borrowed(set.items()),
            Some(value @ Value::Map(_)) => {
                Cow::Owned(super::expr::rows_of(value.clone()).unwrap_or_default())
            }
            _ => Cow::Borrowed(&[]),
        };
        if f.len == rows.len()
            && f.item_slots.len() >= f.len
            && f.item_slots
                .iter()
                .zip(rows.iter())
                .all(|(&slot, item)| self.ctx.row_is_current(slot, item))
        {
            return None;
        }
        Some(match (snapshot, rows) {
            (Some(Snapshot::List(list)), Cow::Borrowed(rows)) => rows
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    if matches!(value, Value::Record(_)) {
                        Snapshot::Row(Rc::clone(list), start + i)
                    } else {
                        Snapshot::new(value.clone())
                    }
                })
                .collect(),
            (_, rows) => rows.into_owned().into_iter().map(Snapshot::new).collect(),
        })
    }

    /// Reconciles a keyed `for` (RFC-0068 §4b) against its new list.
    ///
    /// A row whose key is in the new list keeps everything it has: its lowered
    /// body, so its `var`s, memos and effects, and its element signal, so its
    /// animations (they are keyed by that signal). Its loop variable and index
    /// are rewritten, and what reads them updates as any read does. A key that
    /// is new gets a body of its own; one that is gone is retired, or kept
    /// drawn after the live rows while its `on leave` plays. The pool's arrays
    /// end up in the list's order, so everything that walks a pool is
    /// unchanged. Returns whether anything changed.
    fn reconcile_keyed_for(&mut self, pool: usize, items: Option<&mut [Snapshot]>) -> bool {
        let mut dirtied = false;
        if let Some(items) = items {
            dirtied |= self.rematch_keyed_rows(pool, items);
        }
        // Rows that were leaving go once their motion has settled.
        let f = &self.for_pools[pool];
        if f.leaving_to > f.len
            && self.frame_seq > f.leaving_since
            && !self.leave_busy_prev.contains(&for_group(pool))
        {
            let from = f.len;
            self.retire_keyed_rows(pool, from);
            self.for_pools[pool].leaving_to = from;
            dirtied = true;
        }
        dirtied
    }

    /// The part of [`reconcile_keyed_for`](Self::reconcile_keyed_for) that runs
    /// when the list is not the one the rows were made for.
    #[allow(clippy::too_many_lines)]
    fn rematch_keyed_rows(&mut self, pool: usize, items: &mut [Snapshot]) -> bool {
        use std::collections::{HashMap, HashSet};
        let mut dirtied = false;
        // 1. Each item's key, read in the loop's scope.
        let Some(mut keyed) = self.for_pools[pool].keyed.take() else {
            return false;
        };
        let Some(mut key_fn) = keyed.key_fn.take() else {
            self.for_pools[pool].keyed = Some(keyed);
            return false;
        };
        let key_item = keyed.key_item;
        let key_span = keyed.key_span;
        let mut reprs: Vec<KeyRepr> = Vec::with_capacity(items.len());
        for it in items.iter_mut() {
            self.ctx.swap_row(key_item, it);
            reprs.push(KeyRepr::of(&key_fn(&mut self.ctx)));
            self.ctx.swap_row(key_item, it);
        }
        keyed.key_fn = Some(key_fn);
        // 2. Match them with the rows there are. A second item with a key an
        // earlier one has is not drawn.
        let mut old_keys = std::mem::take(&mut keyed.keys);
        let old_by_key: HashMap<&KeyRepr, usize> =
            old_keys.iter().enumerate().map(|(i, k)| (k, i)).collect();
        let mut seen: HashSet<&KeyRepr> = HashSet::with_capacity(items.len());
        // (the old row it keeps, if any, and the item it shows)
        let mut live: Vec<(Option<usize>, usize)> = Vec::with_capacity(items.len());
        let mut kept = vec![false; old_keys.len()];
        for (j, repr) in reprs.iter().enumerate() {
            if !seen.insert(repr) {
                let key = key_text(&reprs[j]);
                let already = self.errors.iter().any(|e| {
                    matches!(e, CompileError::DuplicateForKey { span, key: k }
                        if *span == key_span && *k == key)
                });
                if !already {
                    self.errors.push(CompileError::DuplicateForKey {
                        span: key_span,
                        key,
                    });
                }
                continue;
            }
            let old = old_by_key.get(repr).copied();
            if let Some(o) = old {
                kept[o] = true;
            }
            live.push((old, j));
        }
        drop(old_by_key);
        // 3. Take the rows apart and put them together in the list's order.
        let f = &mut self.for_pools[pool];
        let old_len = f.len;
        let mut bodies: Vec<Option<Vec<RenderNode>>> = std::mem::take(&mut f.bodies)
            .into_iter()
            .map(Some)
            .collect();
        let mut scopes: Vec<Option<Vec<ScopeId>>> = std::mem::take(&mut f.slot_scopes)
            .into_iter()
            .map(Some)
            .collect();
        let old_slots = std::mem::take(&mut f.item_slots);
        let old_index_slots = std::mem::take(&mut keyed.index_slots);
        let mut n_bodies = Vec::with_capacity(live.len());
        let mut n_scopes = Vec::with_capacity(live.len());
        let mut n_slots = Vec::with_capacity(live.len());
        let mut n_index = Vec::with_capacity(live.len());
        let mut n_keys = Vec::with_capacity(live.len());
        let mut moved = false;
        for (pos, &(old, j)) in live.iter().enumerate() {
            if let Some(o) = old {
                let (Some(body), Some(scope)) = (bodies[o].take(), scopes[o].take()) else {
                    continue;
                };
                moved |= o != pos;
                n_bodies.push(body);
                n_scopes.push(scope);
                n_slots.push(old_slots[o]);
                n_index.push(old_index_slots[o]);
            } else {
                moved = true;
                let (slot, index) = keyed.spare.pop().unwrap_or_else(|| {
                    (
                        self.ctx.create_signal(Value::Unit),
                        self.ctx.create_signal(Value::Int(0)),
                    )
                });
                // Written before the body is lowered, so what a `var` starts
                // from reads the item it is made for.
                self.ctx.swap_row(slot, &mut items[j]);
                #[allow(clippy::cast_possible_wrap)]
                self.ctx.reset_signal_silent(index, Value::Int(pos as i64));
                let keyed_row = self.inspect_row_key(&reprs[j]);
                let (body, body_scopes) = self.lower_for_body(pool, slot, Some(index), keyed_row);
                n_bodies.push(body);
                n_scopes.push(body_scopes);
                n_slots.push(slot);
                n_index.push(index);
            }
            n_keys.push(std::mem::replace(&mut reprs[j], KeyRepr::Other));
        }
        // The rows that are gone: still going (kept drawn), going now with an
        // `on leave` (kept drawn), or gone.
        let live_n = n_bodies.len();
        let mut dying: Vec<usize> = Vec::new();
        let mut leaving: Vec<usize> = Vec::new();
        let mut started_leaving = false;
        for o in 0..old_keys.len() {
            if kept[o] {
                continue;
            }
            if o >= old_len {
                leaving.push(o);
                continue;
            }
            let leaves = self.state_uses.leave && {
                let pools = Pools {
                    fors: &self.for_pools,
                    whens: &self.when_pools,
                    navs: &self.nav_pools,
                };
                bodies[o]
                    .as_deref()
                    .is_some_and(|b| has_leave_block(b, &pools))
            };
            if leaves {
                self.ctx.detach_row(old_slots[o]);
                started_leaving = true;
                leaving.push(o);
            } else {
                dying.push(o);
            }
        }
        moved |= started_leaving || !dying.is_empty();
        for &o in leaving.iter().chain(dying.iter()) {
            let (Some(body), Some(scope)) = (bodies[o].take(), scopes[o].take()) else {
                continue;
            };
            n_bodies.push(body);
            n_scopes.push(scope);
            n_slots.push(old_slots[o]);
            n_index.push(old_index_slots[o]);
            n_keys.push(std::mem::replace(&mut old_keys[o], KeyRepr::Other));
        }
        let seq = self.frame_seq;
        let f = &mut self.for_pools[pool];
        f.bodies = n_bodies;
        f.slot_scopes = n_scopes;
        f.item_slots = n_slots;
        f.len = live_n;
        f.leaving_to = live_n + leaving.len();
        if started_leaving {
            f.leaving_since = seq;
        }
        keyed.index_slots = n_index;
        keyed.keys = n_keys;
        f.keyed = Some(keyed);
        // Each row is on screen by the place it has now.
        for (at, scopes) in f.slot_scopes.iter().enumerate() {
            self.ctx.shown_while(scopes, f.list, Shown::Row(at));
        }
        // 4. Rows that are gone for good go now.
        if !dying.is_empty() {
            let from = live_n + leaving.len();
            self.retire_keyed_rows(pool, from);
        }
        // 5. Rebind what the rows read. An unchanged value writes nothing.
        for (pos, &(old, j)) in live.iter().enumerate() {
            // A new row already owns its item and index from step 3.
            if old.is_none() {
                continue;
            }
            let (slot, index) = {
                let f = &self.for_pools[pool];
                let Some(k) = f.keyed.as_ref() else {
                    break;
                };
                (f.item_slots[pos], k.index_slots[pos])
            };
            let item = std::mem::replace(&mut items[j], Snapshot::Inline(Value::Unit));
            dirtied |= self.ctx.update_row(slot, item);
            #[allow(clippy::cast_possible_wrap)]
            let at = Value::Int(pos as i64);
            if self.ctx.peek_signal(index) != at {
                self.ctx.write_signal(index, at);
                dirtied = true;
            }
        }
        dirtied | moved
    }

    /// Retires the rows of a keyed `for` from `from` to the end of its arrays:
    /// their animations and element signals first (the signals go to the next
    /// rows), then their scopes and nodes.
    pub(super) fn retire_keyed_rows(&mut self, pool: usize, from: usize) {
        let to = self.for_pools[pool].bodies.len();
        self.drop_slot_state(pool, from, to);
        let f = &mut self.for_pools[pool];
        let Some(k) = f.keyed.as_mut() else {
            return;
        };
        let bodies = f.bodies.split_off(from);
        let scopes = f.slot_scopes.split_off(from);
        let slots = f.item_slots.split_off(from);
        let indices = k.index_slots.split_off(from);
        k.keys.truncate(from);
        k.spare.extend(slots.into_iter().zip(indices));
        for s in scopes {
            self.retired.scopes.extend(s);
        }
        for body in bodies {
            self.retire_nodes(body);
        }
    }

    /// Gives back the branch of `when` pool `pool` that has gone, if a view in
    /// it has state: one that comes back starts again from its first values. A
    /// branch with none is kept as it was lowered, since the next time it shows
    /// it would only be lowered into the same.
    fn retire_branch_with_state(&mut self, pool: usize, then: bool) {
        if !self.subtree_state && self.controlled.is_empty() {
            return;
        }
        let p = &self.when_pools[pool];
        let branch = if then { &p.then } else { &p.els };
        if !branch.as_ref().is_some_and(|b| holds_state(b, self)) {
            return;
        }
        let p = &mut self.when_pools[pool];
        let (nodes, scopes) = if then {
            (p.then.take(), std::mem::take(&mut p.then_scopes))
        } else {
            (p.els.take(), std::mem::take(&mut p.els_scopes))
        };
        self.retire_subtree(scopes, nodes.unwrap_or_default());
    }

    /// Gives back the rows of `for` pool `pool` from `from` on, which are gone,
    /// if a view in any of them has state (see
    /// [`retire_branch_with_state`](Self::retire_branch_with_state)). Their
    /// element signals stay, as when the pool is trimmed.
    fn retire_rows_with_state(&mut self, pool: usize, from: usize) {
        if !self.subtree_state && self.controlled.is_empty() {
            return;
        }
        let gone = self.for_pools[pool].bodies.iter().skip(from);
        if !gone.into_iter().any(|b| holds_state(b, self)) {
            return;
        }
        let f = &mut self.for_pools[pool];
        let bodies = f.bodies.split_off(from);
        let scopes = f.slot_scopes.split_off(from);
        for (nodes, scopes) in bodies.into_iter().zip(scopes) {
            self.retire_subtree(scopes, nodes);
        }
    }

    /// Whether the branch of `when` pool `pool` that has just been left
    /// holds an element with an `on leave` block (RFC-0066 §3).
    fn branch_leaves(&self, pool: usize, then: bool) -> bool {
        let pools = Pools {
            fors: &self.for_pools,
            whens: &self.when_pools,
            navs: &self.nav_pools,
        };
        let p = &self.when_pools[pool];
        let branch = if then {
            p.then.as_ref()
        } else {
            p.els.as_ref()
        };
        branch.is_some_and(|nodes| has_leave_block(nodes, &pools))
    }

    /// Whether rows `from..to` of `for` pool `pool` hold an element with an `on
    /// leave` block (RFC-0066 §3).
    fn rows_leave(&self, pool: usize, from: usize, to: usize) -> bool {
        let pools = Pools {
            fors: &self.for_pools,
            whens: &self.when_pools,
            navs: &self.nav_pools,
        };
        self.for_pools[pool]
            .bodies
            .iter()
            .take(to)
            .skip(from)
            .any(|b| has_leave_block(b, &pools))
    }

    /// Builds the atlas layout for a node slice, expanding reactive `when`/`for`
    /// (RFC-0018) into their concrete children first. Returns the child atlas ids
    /// in paint order, appending each subtree's flat-id list to `flat_ids`.
    fn build_children(
        &mut self,
        nodes: &[RenderNode],
        pools: Pools<'_>,
        flat_ids: &mut Vec<FlatNode>,
    ) -> ChildIds {
        // The expansion refs borrow `nodes`/`pools`, never `self`, so `&mut self`
        // stays free for `build_layout_tree` below.
        let concrete = self.expand_concrete(nodes, pools);
        let mut ids = self.retained.take_children(concrete.len());
        // The instance each child belongs to, exactly as the paint walk does it:
        // a `with` on a *layout* prop is sampled here, one pass before paint, and
        // must key to the same row there and here or the two passes drive two
        // different animations off one written clause.
        let enclosing = self.anim_slot;
        let scrolled = self.stacked == Stacked::Scrolled;
        for c in concrete.iter() {
            self.anim_slot = c.slot;
            if scrolled {
                self.stacked = Stacked::Scrolled;
            }
            if let Ok(id) = self.build_layout_tree(c.node, pools, flat_ids) {
                ids.push(id);
            }
        }
        if scrolled {
            self.stacked = Stacked::No;
        }
        // The caller's own style (`gap`, `p`, …) is evaluated *after* this
        // returns, so the walk owes it the slot it came in with rather than
        // whichever row happened to be last.
        self.anim_slot = enclosing;
        ids
    }

    /// The layout leaf of a `Text`, measured against the environment the caller
    /// has restored.
    fn build_text_leaf(
        &mut self,
        attrs: &[Attr],
        state_blocks: &[crate::parser::ast::StateBlock],
        content: ScopeId,
        flat_ids: &mut Vec<FlatNode>,
    ) -> Result<byard_core::atlas::layout::AtlasNodeId, byard_core::atlas::AtlasError> {
        use byard_core::atlas::layout::LeafSize;
        // RFC-0016: a responsive `size:` changes what is measured, so
        // it has to be seen here as well as at paint.
        let raw_attrs = attrs;
        let attrs = resolve_state_attrs(
            attrs,
            state_blocks,
            crate::interp::events::StyleState::empty(),
            &std::collections::HashMap::new(),
            &|c| viewport_holds(c, self.viewport, &self.theme),
        );
        // RFC-0061: a leaf has no children, so its place in the build order is
        // known now and its interaction states can move its layout properties.
        let attrs = self.with_layout_states(
            "Text",
            &attrs,
            StateSource {
                raw: raw_attrs,
                blocks: state_blocks,
                bound_sig: None,
            },
        );
        let attrs = self.pick_keywords(attrs);
        let attrs: &[Attr] = &attrs;
        let typo_size = self.eval_typo_size(attrs);
        let font_size = self.text_font_size(attrs, typo_size);
        self.record_text(attrs, content, font_size);
        // RFC-0005 default text wrap: `wrap` defaults to `true`. A
        // wrapping `Text` becomes a measured leaf that the atlas sizes to
        // the width its parent offers during layout (via the shared
        // `TextMeasurer`), so it reflows without an explicit `width`. An
        // explicit `width` fixes the wrap width; `wrap: false` opts out to
        // a fixed natural single-line leaf (may overflow, the caller's
        // choice). `fallback` is the natural size for the no-sizer path.
        let face = self.resolve_face(attrs);
        let family = self.resolve_family(attrs);

        // The layout attributes an element in a `Row` or `Column`
        // takes. A `Text` with none of them never reaches this, so the
        // common leaf stays what it was: no style evaluated, none set.
        let boxed = self.text_box(attrs);
        let pad_w = boxed.padding.left + boxed.padding.right;
        let pad_h = boxed.padding.top + boxed.padding.bottom;
        #[allow(clippy::cast_precision_loss)]
        let explicit_w = self.eval_px_prop(attrs, "width");
        let wrap = self.eval_bool_prop(attrs, "wrap") != Some(false);
        let max_lines = if wrap {
            self.text_max_lines(attrs)
        } else {
            None
        };
        let text = match self.ctx.binding_ref(content) {
            Some(Value::Str(s)) => std::borrow::Cow::Borrowed(s.as_str()),
            other => std::borrow::Cow::Owned(other.map_or_else(String::new, Value::to_text)),
        };
        let (nat_w, nat_h) = if wrap && explicit_w.is_none() {
            self.text_measurer
                .borrow_mut()
                .get_or_insert_with(byard_core::text::TextMeasurer::new)
                .measure_intrinsic(&text, font_size, face, family.as_deref())
        } else {
            self.measure_text_wrapped(&text, font_size, None, face, family.as_deref())
        };
        if !wrap {
            // A single line is never reshaped to a width, so `width`
            // is the leaf's width whatever the text measures (the
            // paint pass clips what does not fit), and without one the
            // leaf is the text's natural width.
            let size = LeafSize::new(
                explicit_w.unwrap_or(nat_w + pad_w),
                boxed.height.unwrap_or(nat_h + pad_h),
            );
            let id = if boxed == byard_core::atlas::TextBox::default() {
                self.atlas.add_leaf(size)?
            } else {
                self.atlas.add_fixed_text_leaf(size, boxed)?
            };
            self.apply_flex_item(attrs, id, false, self.stacked == Stacked::Scrolled)?;
            flat_ids.push(FlatNode::leaf(id));
            return Ok(id);
        }
        let id = self.atlas.add_text_leaf_cow(
            byard_core::atlas::TextLeaf {
                content: text,
                font_size,
                weight: face.weight,
                spacing: face.spacing,
                axes: face.axes.to_keep(),
                family,
                width: explicit_w,
                fallback: (nat_w + pad_w, nat_h + pad_h),
                max_lines,
            },
            boxed,
        )?;
        let whole = self.stacked == Stacked::Scrolled && writes_height(attrs);
        self.apply_flex_item(attrs, id, false, whole)?;
        flat_ids.push(FlatNode::leaf(id));
        Ok(id)
    }

    /// The leaf of a view that draws itself, or that the system draws: as big as it
    /// says, and along an axis it leaves free as big as the room it is given.
    #[allow(clippy::cast_possible_truncation)]
    fn build_view_leaf(
        &mut self,
        attrs: &[Attr],
        width: Option<f32>,
        height: Option<f32>,
    ) -> Result<byard_core::atlas::layout::AtlasNodeId, byard_core::atlas::AtlasError> {
        let id = if let (Some(w), Some(h)) = (width, height) {
            self.atlas
                .add_leaf(byard_core::atlas::layout::LeafSize::new(w, h))?
        } else {
            let grow = self.eval_float_prop(attrs, "grow").unwrap_or(1.0) as f32;
            self.atlas.add_filling_leaf(width, height, grow)?
        };
        self.apply_flex_item(attrs, id, false, self.stacked == Stacked::Scrolled)?;
        Ok(id)
    }

    pub(super) fn build_layout_tree(
        &mut self,
        node: &RenderNode,
        pools: Pools<'_>,
        flat_ids: &mut Vec<FlatNode>,
    ) -> Result<byard_core::atlas::layout::AtlasNodeId, byard_core::atlas::AtlasError> {
        use byard_core::atlas::layout::LeafSize;
        match node {
            // Reactive `when`/`for` are expanded to their concrete children by
            // `build_children` before reaching here (RFC-0018), so they never
            // arrive as a single layout node.
            RenderNode::When { .. } | RenderNode::For { .. } => {
                unreachable!("when/for are expanded by build_children before build_layout_tree")
            }
            // Neither an effect nor what a subtree owns has a layout box;
            // `expand_concrete` drops them before the build walk can reach one.
            RenderNode::Effect { .. } | RenderNode::Owned(_) => {
                unreachable!("effects are dropped by expand_concrete before build_layout_tree")
            }
            // RFC-0026: a navigation container lays out one wrapper per live
            // screen. The screen the navigation names is in the container's
            // normal flow, so the container measures to it exactly as it would
            // to an ordinary child; a screen that is only transitioning in or
            // out is absolute over the same rect, so the two overlap without
            // either displacing the other or perturbing the measured size.
            RenderNode::Nav { pool, .. } => {
                use byard_core::atlas::layout::{ContainerStyle, FlexDir};
                let Some(p) = pools.navs.get(*pool) else {
                    let id = self.atlas.add_leaf(LeafSize::new(0.0, 0.0))?;
                    flat_ids.push(FlatNode::leaf(id));
                    return Ok(id);
                };
                let opened = self.record_open();
                let mut screen_ids = Vec::with_capacity(p.live.len());
                let parent = flat_ids.len();
                for screen in &p.live {
                    let around = flat_ids.len();
                    let inside = self.record_open();
                    let child_ids =
                        self.build_children(&p.entries[screen.entry].nodes, pools, flat_ids);
                    let style = ContainerStyle::default()
                        .with_direction(FlexDir::Column)
                        .with_grow(1.0)
                        .with_absolute(!screen.in_flow);
                    self.record_close(inside, "Column", &[], &style, 0);
                    let screen_id = self.atlas.add_container(style, &child_ids)?;
                    self.retained.recycle_children(child_ids);
                    FlatNode::enclose(flat_ids, around, screen_id);
                    screen_ids.push(screen_id);
                }
                let style = self.eval_container_style("NavStack", &p.attrs);
                self.record_close(opened, "Box", &p.attrs, &style, 0);
                let id = self.atlas.add_container(style, &screen_ids)?;
                FlatNode::enclose(flat_ids, parent, id);
                Ok(id)
            }
            RenderNode::Spacer { attrs, .. } => {
                // RFC-0005: a `Spacer` is a *flexible* gap, `grow` (default 1)
                // is its share of the parent's free space, `basis` its size
                // before growing. Both are read through the ordinary prop path,
                // so they are reactive (and animatable) like any other value.
                let grow = self.eval_float_prop(attrs, "grow").unwrap_or(1.0) as f32;
                let basis = self.eval_float_prop(attrs, "basis").unwrap_or(0.0) as f32;
                self.record_spacer(grow, basis);
                let id = self.atlas.add_flex_leaf(grow, basis)?;
                flat_ids.push(FlatNode::leaf(id));
                Ok(id)
            }
            // RFC-0017: an `Overlay` occupies zero space in its parent's flow,
            // its children are laid out separately against the viewport in the
            // deferred overlay phase. A leaf out of the flow keeps the parallel
            // flat-id cursor aligned and moves no sibling: one in the flow would
            // still take a `gap`, a share of `justify: between` or a grid cell.
            RenderNode::Overlay { .. } => {
                let id = self.atlas.add_aside()?;
                flat_ids.push(FlatNode::leaf(id));
                Ok(id)
            }
            RenderNode::Image {
                attrs,
                env_snapshot,
                ..
            } => {
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                let w = self.eval_px_prop(attrs, "width").unwrap_or(100.0);
                let h = self.eval_px_prop(attrs, "height").unwrap_or(100.0);
                let id = self.atlas.add_leaf(LeafSize::new(w, h))?;
                self.apply_flex_item(attrs, id, false, self.stacked == Stacked::Scrolled)?;
                self.env.truncate(env_base);
                flat_ids.push(FlatNode::leaf(id));
                Ok(id)
            }
            // A `Canvas` is a fixed-size drawing surface (RFC-0020 §1): both
            // dimensions are required (enforced by `validate_canvas`); the 0
            // fallback keeps a mis-declared canvas laid out (collapsed) rather
            // than aborting the whole tree.
            RenderNode::Canvas {
                attrs,
                env_snapshot,
                ..
            } => {
                // Sized from the scope it was instantiated in, like any other
                // element (see the `Box` arm below).
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                let w = self.eval_px_prop(attrs, "width").unwrap_or(0.0);
                let h = self.eval_px_prop(attrs, "height").unwrap_or(0.0);
                self.record_canvas(w, h);
                let id = self.atlas.add_leaf(LeafSize::new(w, h))?;
                self.apply_flex_item(attrs, id, false, self.stacked == Stacked::Scrolled)?;
                self.env.truncate(env_base);
                flat_ids.push(FlatNode::leaf(id));
                Ok(id)
            }
            // RFC-0039: a native view is laid out by asking it. The `width`
            // and `height` props, if written, are what layout already knows,
            // and `measure` gets the chance to answer with something else (an
            // intrinsic size) or to keep them.
            //
            // A view that leaves both axes free is a flex leaf rather than a
            // zero-sized one: "fill" is the answer a chart or a map gives, and
            // a leaf of size zero would be an invisible widget with no error
            // anywhere, which is exactly the silent failure the engine forbids.
            RenderNode::Native {
                attrs,
                env_snapshot,
                slot,
                uid,
                ..
            } => {
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                let known = byard_core::render::Measure {
                    width: self.eval_px_prop(attrs, "width"),
                    height: self.eval_px_prop(attrs, "height"),
                };
                let answer = self
                    .native_views
                    .get(*slot)
                    .and_then(Option::as_ref)
                    .map_or(known, |e| e.view.measure(known));
                let id = self.build_view_leaf(attrs, answer.width, answer.height)?;
                self.env.truncate(env_base);
                flat_ids.push(FlatNode::leaf(id));
                if let Some(idx) = self.atlas.node_index(id) {
                    self.elem_uids.push((idx, *uid));
                }
                Ok(id)
            }
            // RFC-0069 §2: a platform view is laid out like a native one, from
            // the `width`/`height` it writes. It has no `measure` to ask: its
            // Rust half runs on the main thread, which layout never touches.
            RenderNode::Platform {
                attrs,
                env_snapshot,
                ..
            } => {
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                let w = self.eval_px_prop(attrs, "width");
                let h = self.eval_px_prop(attrs, "height");
                let id = self.build_view_leaf(attrs, w, h)?;
                self.env.truncate(env_base);
                flat_ids.push(FlatNode::leaf(id));
                Ok(id)
            }
            // A VectorIcon is a square leaf sized by its `size` prop (default 24),
            // RFC-0009 §1.
            RenderNode::Vector {
                attrs,
                env_snapshot,
                ..
            } => {
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                let s = self.eval_px_prop(attrs, "size").unwrap_or(24.0);
                let id = self.atlas.add_leaf(LeafSize::new(s, s))?;
                self.apply_flex_item(attrs, id, false, self.stacked == Stacked::Scrolled)?;
                self.env.truncate(env_base);
                flat_ids.push(FlatNode::leaf(id));
                Ok(id)
            }
            RenderNode::Text {
                attrs,
                content,
                state_blocks,
                env_snapshot,
                uid,
                ..
            } => {
                // The scope the run was written in, so a `size:` that reads a
                // view parameter measures with the instance's value.
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                let out = self.build_text_leaf(attrs, state_blocks, *content, flat_ids);
                self.env.truncate(env_base);
                // A run tagged `as name` is found by that name, as a box is.
                if let (Some(uid), Ok(id)) = (uid, &out) {
                    if let Some(idx) = self.atlas.node_index(*id) {
                        self.elem_uids.push((idx, *uid));
                    }
                }
                out
            }
            RenderNode::Box {
                name,
                attrs,
                state_blocks,
                children,
                env_snapshot,
                bound_sig,
                measure,
                uid,
                ..
            } => {
                // RFC-0071 §3: a host that draws the menus itself gives them
                // no room: a leaf out of the flow keeps the flat-id cursor
                // aligned while the paint walk skips the subtree.
                if self.host_draws_menu(name.as_str()) {
                    let id = self.atlas.add_aside()?;
                    flat_ids.push(FlatNode::leaf(id));
                    return Ok(id);
                }
                // RFC-0016 responsive variants reach layout here, one pass ahead
                // of paint and with no interaction state, so only viewport
                // blocks can apply. An interaction block's layout properties
                // still do not relayout (hover must not move its own box), and
                // a breakpoint's do, since a narrow window is exactly when a
                // padding or a direction should change. Borrowed unchanged when
                // the box has no blocks, which is nearly every box.
                let raw_attrs: &[Attr] = attrs;
                let attrs = resolve_state_attrs(
                    attrs,
                    state_blocks,
                    crate::interp::events::StyleState::empty(),
                    &std::collections::HashMap::new(),
                    &|c| viewport_holds(c, self.viewport, &self.theme),
                );
                // The same restore the paint walk does, for the same reason and
                // one pass earlier: a box's *size* is as much a function of the
                // scope it was instantiated in as its colour is. `width: row.w`
                // inside a `for`, a user view's `width: size`, layout reads
                // those attrs through the ordinary prop path, so without the
                // instance environment they resolve to nothing and the element
                // silently falls back to its default (a `width`-less box fills
                // its parent). Empty at the top level (no-op).
                let env_base = self.env.len();
                self.env.restore(env_snapshot.as_ref());
                // A `?:` between keywords is read now that the scope is back.
                let attrs = self.pick_keywords(attrs);
                let attrs: &[Attr] = &attrs;
                if let Some(sig) = bound_sig.filter(|sig| self.controlled.contains_key(sig)) {
                    self.follow_source(name.as_str(), attrs, sig, *uid);
                }
                // Taken before the children are built, so only the direct child
                // of a `ZStack` sees that it is one.
                let parent = std::mem::take(&mut self.stacked);

                // Read here, with the scope the element was made in, and kept for
                // the grid, which places its children once it has them all.
                let place = (parent == Stacked::InGrid)
                    .then(|| self.grid_child_placement(attrs))
                    .flatten();
                let subtree_start = flat_ids.len();
                let out = self.build_box_layout(
                    *uid,
                    name,
                    attrs,
                    StateSource {
                        raw: raw_attrs,
                        blocks: state_blocks,
                        bound_sig: *bound_sig,
                    },
                    children,
                    pools,
                    flat_ids,
                );
                let out = out.and_then(|id| {
                    let whole = parent == Stacked::Scrolled && writes_height(attrs);
                    self.apply_flex_item(attrs, id, parent == Stacked::Yes, whole)?;
                    Ok(id)
                });
                // After the children, which may be grids with places of their own.
                if parent == Stacked::InGrid {
                    self.grid_place = place;
                }
                if out.is_err() {
                    // A rejected subtree contributes no ids to the paint walk.
                    flat_ids.truncate(subtree_start);
                }
                // RFC-0062: an element whose states another names has its value
                // states (`checked`, `selected`, `invalid`, `disabled`) read here,
                // where its attributes are in scope, so that an element written
                // before it can follow them in the same frame.
                if self.remote_targets.contains(uid) {
                    let mut value = self.prop_style_state(attrs, *bound_sig, name.as_str());
                    if self.eval_bool_prop(attrs, "disabled") == Some(true) {
                        value = value.union(crate::interp::events::StyleState::DISABLED);
                    }
                    self.elem_value_states.insert(*uid, value);
                }
                self.env.truncate(env_base);
                // RFC-0038: pair the element with the node that will hold its
                // resolved rect. Recorded here because this is the one point
                // where both are in hand, and skipped entirely by an element
                // that declared no `on measure`.
                if let (Some(slot), Ok(id)) = (measure, &out) {
                    self.measure_targets.push((*id, *slot));
                }
                // The index this element got is its place in the build order;
                // the uid is what it is. Focus follows the second.
                if let Ok(id) = &out {
                    if let Some(idx) = self.atlas.node_index(*id) {
                        self.elem_uids.push((idx, *uid));
                    }
                }
                out
            }
        }
    }

    /// Lays the `shrink` and `align_self` an element wrote over its layout node.
    /// An element that writes neither costs nothing, unless its node had them
    /// last build (a breakpoint dropped them), in which case they are undone.
    ///
    /// In a `ZStack` (`in_stack`) the child is placed in one grid cell, where
    /// `align_self` reaches only the vertical axis. `align_self: stretch`, and a
    /// `grow` above zero, both mean "fill the stack" there, so they stretch the
    /// horizontal axis too (RFC-0059); a child with a size of its own keeps it.
    ///
    /// A child that is `whole` keeps the height it has unless it says `shrink`:
    /// it is in a `ScrollView`, where what does not fit is scrolled to.
    fn apply_flex_item(
        &mut self,
        attrs: &[Attr],
        id: byard_core::atlas::layout::AtlasNodeId,
        in_stack: bool,
        whole: bool,
    ) -> Result<(), byard_core::atlas::AtlasError> {
        use byard_core::atlas::{Align, FlexItem};
        let writes = attrs.iter().any(|a| {
            matches!(a.kind, AttrKind::Prop { .. })
                && (matches!(
                    a.name.as_str(),
                    "shrink"
                        | "align_self"
                        | "min_width"
                        | "max_width"
                        | "min_height"
                        | "max_height"
                ) || (in_stack && a.name.as_str() == "grow"))
        });
        if !writes && !whole && !self.atlas.has_flex_items() {
            return Ok(());
        }
        let mut item = FlexItem::default();
        if writes {
            #[allow(clippy::cast_possible_truncation)]
            {
                item.shrink = self.eval_float_prop(attrs, "shrink").map(|v| v as f32);
            }

            // RFC-0064: static bounds on the size layout settles on.
            item.min_width = self.eval_px_prop(attrs, "min_width");
            item.max_width = self.eval_px_prop(attrs, "max_width");
            item.min_height = self.eval_px_prop(attrs, "min_height");
            item.max_height = self.eval_px_prop(attrs, "max_height");
            item.align_self = attrs.iter().find_map(|a| match &a.kind {
                AttrKind::Prop { value } if a.name.as_str() == "align_self" => {
                    Self::enum_token(value).map(|t| match t {
                        "start" => Align::Start,
                        "center" => Align::Center,
                        "end" => Align::End,
                        _ => Align::Stretch,
                    })
                }
                _ => None,
            });
            if in_stack {
                let grows = self.eval_float_prop(attrs, "grow").is_some_and(|g| g > 0.0);
                if grows || item.align_self == Some(Align::Stretch) {
                    // Stretching fills an axis only where the child has no size
                    // of its own; along an axis it does, it keeps that size and
                    // sits where the stack's `alignment` puts it (a 1 high rule
                    // that stretches across a `bottom_start` stack is at the
                    // bottom, not at the top where a plain stretch would leave it).
                    let sized = |axis: &str| {
                        attrs.iter().any(|a| {
                            a.name.as_str() == axis && matches!(a.kind, AttrKind::Prop { .. })
                        })
                    };
                    item.align_self = (!sized("height")).then_some(Align::Stretch);
                    item.justify_self = (!sized("width")).then_some(Align::Stretch);
                }
            }
        }
        if whole {
            item.shrink = item.shrink.or(Some(0.0));
        }
        self.atlas.set_flex_item(id, item)
    }

    /// The `max_lines` of a `Text`, `None` when it writes none (RFC-0064).
    pub(super) fn text_max_lines(&mut self, attrs: &[Attr]) -> Option<u32> {
        self.eval_int_prop(attrs, "max_lines")
            .map(|n| u32::try_from(n.max(1)).unwrap_or(u32::MAX))
    }

    /// The layout box of a `Text`: its `height`, `grow`, padding and
    /// margin. All-default, without evaluating anything, when the `Text`
    /// writes none of them.
    fn text_box(&mut self, attrs: &[Attr]) -> byard_core::atlas::TextBox {
        let has_box = attrs
            .iter()
            .any(|a| matches!(a.kind, AttrKind::Prop { .. }) && is_text_box_attr(a.name.as_str()));
        if !has_box {
            return byard_core::atlas::TextBox::default();
        }
        let style = self.eval_container_style("Text", attrs);
        byard_core::atlas::TextBox {
            height: style.height,
            grow: style.grow,
            basis: style.basis,
            padding: style.padding,
            margin: style.margin,
            min_height: None,
            max_height: None,
        }
    }

    /// The `Box`-family layout body, split out so its one caller can bracket it
    /// with the box's restored instance environment across every early return.
    #[allow(clippy::too_many_arguments)]
    fn build_box_layout(
        &mut self,
        uid: u32,
        name: &Symbol,
        attrs: &[Attr],
        states: StateSource<'_>,
        children: &[RenderNode],
        pools: Pools<'_>,
        flat_ids: &mut Vec<FlatNode>,
    ) -> Result<byard_core::atlas::layout::AtlasNodeId, byard_core::atlas::AtlasError> {
        use byard_core::atlas::layout::LeafSize;
        self.record_control(name.as_str(), attrs, states.bound_sig);
        // Value widgets are leaf nodes with intrinsic default sizes.
        match name.as_str() {
            "Toggle" => {
                let w = self.eval_px_prop(attrs, "width").unwrap_or(50.0);
                let h = self.eval_px_prop(attrs, "height").unwrap_or(30.0);
                let id = self.atlas.add_leaf(LeafSize::new(w, h))?;
                flat_ids.push(FlatNode::leaf(id));
                return Ok(id);
            }
            "Slider" => {
                let width = self.eval_px_prop(attrs, "width");
                let h = self.eval_px_prop(attrs, "height").unwrap_or(24.0);
                let grow = self.eval_float_prop(attrs, "grow").unwrap_or(0.0) as f32;
                let size = LeafSize::new(width.unwrap_or(200.0), h);
                let id = if width.is_none() && grow <= 0.0 && is_stretched(attrs) {
                    self.atlas.add_stretched_leaf(size)?
                } else {
                    self.atlas.add_growing_leaf(size, grow)?
                };
                flat_ids.push(FlatNode::leaf(id));
                return Ok(id);
            }
            // RFC-0018 Checkbox: an 18×18 square by default; `width`/
            // `height` override. Sized square unless overridden so the
            // container and checkmark geometry stay proportional.
            "Checkbox" => {
                let w = self.eval_px_prop(attrs, "width").unwrap_or(18.0);
                let h = self.eval_px_prop(attrs, "height").unwrap_or(18.0);
                let id = self.atlas.add_leaf(LeafSize::new(w, h))?;
                flat_ids.push(FlatNode::leaf(id));
                return Ok(id);
            }
            // RFC-0018 RadioButton: a 20×20 circle by default.
            "RadioButton" => {
                let w = self.eval_px_prop(attrs, "width").unwrap_or(20.0);
                let h = self.eval_px_prop(attrs, "height").unwrap_or(20.0);
                let id = self.atlas.add_leaf(LeafSize::new(w, h))?;
                flat_ids.push(FlatNode::leaf(id));
                return Ok(id);
            }
            "TextField" => {
                let width = self.eval_px_prop(attrs, "width");
                let explicit_h = self.eval_px_prop(attrs, "height");
                let grow = self.eval_float_prop(attrs, "grow").unwrap_or(0.0) as f32;
                // RFC-0064: a field of several lines is as tall as its lines,
                // or, with a range, as its content, between the two.
                let lines = self.field_lines(attrs);
                let (pad_x, pad_top, pad_bottom) = self.field_pads(attrs);
                let line_h = self.field_line_height(attrs);
                let h = match (explicit_h, lines) {
                    (None, FieldLines::Fixed(n)) => n as f32 * line_h + pad_top + pad_bottom,
                    (Some(h), _) => h,
                    _ => 36.0,
                };
                if let (None, FieldLines::Range { min, max }) = (explicit_h, lines) {
                    let text = match states.bound_sig.map(|s| self.ctx.peek_signal(s)) {
                        Some(Value::Str(t)) => t,
                        _ => String::new(),
                    };
                    let font_size = self.field_font_size(attrs);
                    let face = self.field_face(attrs);
                    let family = self.resolve_family(attrs);
                    let pad = byard_core::atlas::Spacing {
                        top: pad_top,
                        right: pad_x,
                        bottom: pad_bottom,
                        left: pad_x,
                    };
                    let fill = width.is_none() && (grow > 0.0 || is_stretched(attrs));
                    let w = width.unwrap_or(200.0);
                    let boxed = byard_core::atlas::TextBox {
                        height: None,
                        grow,
                        basis: (fill && grow > 0.0).then_some(0.0),
                        padding: pad,
                        margin: byard_core::atlas::Spacing::default(),
                        min_height: Some(min as f32 * line_h + pad_top + pad_bottom),
                        max_height: max.map(|m| m as f32 * line_h + pad_top + pad_bottom),
                    };
                    let id = self.atlas.add_text_leaf_boxed(
                        byard_core::atlas::TextLeaf {
                            content: text,
                            font_size,
                            weight: face.weight,
                            spacing: face.spacing,
                            axes: face.axes.to_keep(),
                            family,
                            width: (!fill).then_some(w),
                            fallback: (w, line_h + pad_top + pad_bottom),
                            max_lines: None,
                        },
                        boxed,
                    )?;
                    flat_ids.push(FlatNode::leaf(id));
                    return Ok(id);
                }
                // A field that is told to grow and not how wide to start has no
                // width of its own: it takes the room `grow` hands it, so it
                // cannot squeeze what is beside it. The 200 is the fallback for
                // a field that says neither.
                let id = match width {
                    None if grow > 0.0 => self.atlas.add_fill_leaf(h, grow)?,
                    None if is_stretched(attrs) => {
                        self.atlas.add_stretched_leaf(LeafSize::new(200.0, h))?
                    }
                    _ => self
                        .atlas
                        .add_growing_leaf(LeafSize::new(width.unwrap_or(200.0), h), grow)?,
                };
                flat_ids.push(FlatNode::leaf(id));
                return Ok(id);
            }
            _ => {}
        }
        // RFC-0005 windowed ScrollView: when opted in, build only the
        // visible slice of a single uniform-height list child, bracketed
        // by spacer leaves for the elided rows, so layout is O(visible),
        // not O(list). The same window is recomputed in the render pass.
        if name.as_str() == "ScrollView" {
            if let [
                RenderNode::Box {
                    name: list_name,
                    attrs: list_attrs,
                    children: rows_raw,
                    ..
                },
            ] = children
            {
                // RFC-0018: expand a reactive `for` (or literal rows) to
                // the concrete row nodes, then window over them, so
                // virtualization still lays out only the visible slice.
                let rows = self.expand_concrete(rows_raw, pools);
                if let Some(win) = self.list_window(uid, attrs, rows_raw, pools, rows.len()) {
                    let parent = flat_ids.len();
                    let opened = self.record_open();
                    let list_id = self
                        .build_windowed_list(list_name, list_attrs, &rows, win, pools, flat_ids)?;
                    let style = self.eval_container_style(name.as_str(), attrs);
                    let slot = self.atlas.next_build_slot();
                    self.record_close(opened, name.as_str(), attrs, &style, slot);
                    let id = self.atlas.add_container(style, &[list_id])?;
                    FlatNode::enclose(flat_ids, parent, id);
                    return Ok(id);
                }
            }
        }
        // RFC-0018 `Grid`: a CSS-grid container. Built via its own path so
        // the parent gets grid tracks/gaps and each child can carry an
        // explicit placement.
        if name.as_str() == "Grid" {
            return self.build_grid(attrs, states, children, pools, flat_ids);
        }
        // RFC-0018 `ZStack`: overlapping children, a single-cell grid.
        if name.as_str() == "ZStack" {
            return self.build_zstack(attrs, states, children, pools, flat_ids);
        }
        let parent = flat_ids.len();
        let opened = self.record_open();
        if name.as_str() == "ScrollView" && super::scroll::scroll_axes(attrs).1 {
            self.stacked = Stacked::Scrolled;
        }
        // RFC-0018: expand reactive `when`/`for` children before layout.
        let child_ids = self.build_children(children, pools, flat_ids);
        // RFC-0061: with the children built, this container's place in the build
        // order is known, which is what names it to the router, so its `on
        // <state>` blocks can move its layout properties.
        let attrs = self.with_layout_states(name.as_str(), attrs, states);
        let mut style = self.eval_container_style(name.as_str(), &attrs);
        // A strip told to span its column asks no more of it than a control
        // without a width does, or its content would make the window as wide as
        // that: it starts from nothing and grows inside a box of its own, which
        // is what the column stretches.
        let around = (name.as_str() == "ScrollView"
            && style.scroll_x
            && !style.scroll_y
            && style.width.is_none()
            && is_stretched(&attrs))
        .then(|| {
            let around = byard_core::atlas::ContainerStyle::new(None, None)
                .with_min_size(Some(200.0), None)
                .with_direction(byard_core::atlas::FlexDir::Row)
                .with_grow(style.grow)
                .with_basis(style.basis.take());
            style.width = Some(0.0);
            style.grow = 1.0;
            around
        });
        self.record_close(
            opened,
            name.as_str(),
            &attrs,
            &style,
            self.atlas.next_build_slot(),
        );
        let id = self.atlas.add_container(style, &child_ids)?;
        self.retained.recycle_children(child_ids);
        // The atlas creates parents last, but paint reads them first.
        // Shift this subtree once within the preallocated frame buffer.
        FlatNode::enclose(flat_ids, parent, id);
        match around {
            Some(around) => self.atlas.add_container(around, &[id]),
            None => Ok(id),
        }
    }

    /// `attrs` with the interaction states the container is in applied, when a
    /// state block writes a layout property (RFC-0061); `attrs` as they are, with
    /// no work, when none does (nearly every box).
    ///
    /// The mask is the one paint reads: the router's hover, pressed, focus and
    /// drag bits for the node this container is about to become, and the
    /// prop-driven ones. `disabled:` is read from the element, not from the
    /// router, which only learns of it at paint.
    fn with_layout_states<'a>(
        &mut self,
        name: &str,
        attrs: &'a [Attr],
        states: StateSource<'_>,
    ) -> std::borrow::Cow<'a, [Attr]> {
        use crate::interp::events::StyleState;
        let moves_layout = states.blocks.iter().any(|b| {
            !b.states.is_empty()
                && b.attrs
                    .iter()
                    .any(|a| crate::interp::intrinsics::is_measured(a.name.as_str()))
        });
        if !moves_layout {
            return std::borrow::Cow::Borrowed(attrs);
        }
        let state = if self.eval_bool_prop(states.raw, "disabled") == Some(true) {
            StyleState::DISABLED
        } else {
            self.router
                .style_state(self.atlas.next_build_slot())
                .union(self.prop_style_state(states.raw, states.bound_sig, name))
        };
        let resolved =
            resolve_state_attrs(states.raw, states.blocks, state, &self.elem_states, &|c| {
                viewport_holds(c, self.viewport, &self.theme)
            })
            .into_owned();
        let resolved = self.pick_keywords(std::borrow::Cow::Owned(resolved));
        std::borrow::Cow::Owned(resolved.into_owned())
    }

    /// Builds the atlas subtree for a `Grid` (RFC-0018). Children are expanded
    /// (reactive `when`/`for` first), each built and, if it carries `col`/`row`/
    /// `col_span`/`row_span`, placed explicitly; the rest auto-place. The
    /// container is emitted in the same parent-then-children `flat_ids` order the
    /// generic container path uses, so the render walk's parallel cursor stays
    /// aligned.
    fn build_grid(
        &mut self,
        attrs: &[Attr],
        states: StateSource<'_>,
        children: &[RenderNode],
        pools: Pools<'_>,
        flat_ids: &mut Vec<FlatNode>,
    ) -> Result<byard_core::atlas::layout::AtlasNodeId, byard_core::atlas::AtlasError> {
        let opened = self.record_open();
        let concrete = self.expand_concrete(children, pools);
        let mut child_ids = ChildIds::with_capacity(concrete.len());
        let parent = flat_ids.len();
        let enclosing = self.anim_slot;
        for c in concrete.iter() {
            self.anim_slot = c.slot;
            self.stacked = Stacked::InGrid;
            self.grid_place = None;
            if let Ok(cid) = self.build_layout_tree(c.node, pools, flat_ids) {
                self.atlas.place_grid_child(cid, self.grid_place.take())?;
                child_ids.push(cid);
            }
        }
        self.stacked = Stacked::No;
        self.anim_slot = enclosing;
        let attrs = self.with_layout_states("Grid", attrs, states);
        let attrs: &[Attr] = &attrs;
        let base = self.eval_container_style("Grid", attrs);
        let (cols, rows) = self.eval_grid_templates(attrs);
        let (col_gap, row_gap) = self.eval_grid_gaps(attrs);
        self.record_close(opened, "Grid", attrs, &base, 0);
        let id = self
            .atlas
            .add_grid_container(base, &cols, &rows, col_gap, row_gap, &child_ids)?;
        FlatNode::enclose(flat_ids, parent, id);
        Ok(id)
    }

    /// Reads a grid child's explicit placement (`col`/`row`/`col_span`/
    /// `row_span`) from its attrs, or `None` if it carries none (→ auto-placed).
    /// Only `Box`-family children (Box/Column/Row/Grid/…) carry placement.
    fn grid_child_placement(
        &mut self,
        attrs: &[Attr],
    ) -> Option<byard_core::atlas::GridItemPlacement> {
        let col = self.eval_int_prop(attrs, "col");
        let row = self.eval_int_prop(attrs, "row");
        let col_span = self.eval_int_prop(attrs, "col_span");
        let row_span = self.eval_int_prop(attrs, "row_span");
        byard_core::atlas::GridItemPlacement::from_byld(col, row, col_span, row_span)
    }

    /// Parses a `Grid`'s `columns:`/`rows:` templates (RFC-0018). A missing or
    /// malformed `columns` defaults to a single `auto` track (one column);
    /// missing `rows` leaves rows implicit (Taffy auto-creates them). A malformed
    /// template also pushes a [`CompileError::InvalidGridTemplate`].
    ///
    /// [`CompileError::InvalidGridTemplate`]: crate::diagnostics::CompileError::InvalidGridTemplate
    fn eval_grid_templates(
        &mut self,
        attrs: &[Attr],
    ) -> (
        Vec<byard_core::atlas::GridTrack>,
        Vec<byard_core::atlas::GridTrack>,
    ) {
        let cols = self
            .eval_grid_axis(attrs, "columns")
            .unwrap_or_else(|| vec![byard_core::atlas::GridTrack::Auto]);
        let rows = self.eval_grid_axis(attrs, "rows").unwrap_or_default();
        (cols, rows)
    }

    /// Resolves one grid-template axis attribute to tracks, pushing an
    /// `InvalidGridTemplate` diagnostic on a malformed string. `None` = the
    /// attribute is absent (or not a string).
    fn eval_grid_axis(
        &mut self,
        attrs: &[Attr],
        name: &str,
    ) -> Option<Vec<byard_core::atlas::GridTrack>> {
        let attr = attrs.iter().find(|a| a.name.as_str() == name)?;
        let AttrKind::Prop { value } = &attr.kind else {
            return None;
        };
        let Value::Str(s) = self.eval_pure(value) else {
            return None;
        };
        let parsed = super::intrinsics::parse_grid_template(&s);
        // A view is checked with no arguments, so a template put together from
        // one has a hole in it then, or nothing.
        let written = match value {
            Expr::StrLit(parts, _) => parts.iter().all(|p| matches!(p, StrPart::Text(_))),
            _ => !s.is_empty(),
        };
        if parsed.is_none() && (written || self.expanded_calls.is_none()) {
            self.errors.push(CompileError::InvalidGridTemplate {
                span: attr.span,
                template: s,
            });
        }
        parsed
    }

    /// Resolves a `Grid`'s per-axis gaps: `col_gap`/`row_gap` each fall back to
    /// the shared `gap` (default 0). Returns `(col_gap, row_gap)`.
    fn eval_grid_gaps(&mut self, attrs: &[Attr]) -> (f32, f32) {
        let gap = self.eval_px_prop(attrs, "gap").unwrap_or(0.0);
        let col_gap = self.eval_px_prop(attrs, "col_gap").unwrap_or(gap);
        let row_gap = self.eval_px_prop(attrs, "row_gap").unwrap_or(gap);
        (col_gap, row_gap)
    }

    /// Builds the atlas subtree for a `ZStack` (RFC-0018): a single-cell grid in
    /// which every child overlaps. Emitted in the same parent-then-children
    /// `flat_ids` order as the generic container path so the render walk's cursor
    /// stays aligned, and rendered through the ordinary Box paint path (bg +
    /// children in declaration order, last on top).
    fn build_zstack(
        &mut self,
        attrs: &[Attr],
        states: StateSource<'_>,
        children: &[RenderNode],
        pools: Pools<'_>,
        flat_ids: &mut Vec<FlatNode>,
    ) -> Result<byard_core::atlas::layout::AtlasNodeId, byard_core::atlas::AtlasError> {
        let opened = self.record_open();
        let concrete = self.expand_concrete(children, pools);
        let mut child_ids = ChildIds::with_capacity(concrete.len());
        let parent = flat_ids.len();
        let enclosing = self.anim_slot;
        for c in concrete.iter() {
            self.anim_slot = c.slot;
            self.stacked = Stacked::Yes;
            if let Ok(cid) = self.build_layout_tree(c.node, pools, flat_ids) {
                child_ids.push(cid);
            }
            self.stacked = Stacked::No;
        }
        self.anim_slot = enclosing;
        let attrs = self.with_layout_states("ZStack", attrs, states);
        let attrs: &[Attr] = &attrs;
        let base = self.eval_container_style("ZStack", attrs);
        let align = self.eval_stack_align(attrs);
        self.record_close(opened, "ZStack", attrs, &base, 0);
        let id = self.atlas.add_stack_container(base, align, &child_ids)?;
        FlatNode::enclose(flat_ids, parent, id);
        Ok(id)
    }

    /// Resolves a `ZStack`'s `alignment` prop to a [`StackAlign`], default
    /// `Center`.
    ///
    /// [`StackAlign`]: byard_core::atlas::StackAlign
    fn eval_stack_align(&mut self, attrs: &[Attr]) -> byard_core::atlas::StackAlign {
        use byard_core::atlas::StackAlign;
        for attr in attrs {
            if attr.name.as_str() != "alignment" {
                continue;
            }
            let AttrKind::Prop { value } = &attr.kind else {
                continue;
            };
            if let Some(s) = Self::enum_token(value) {
                return match s {
                    "top_start" => StackAlign::TopStart,
                    "top_end" => StackAlign::TopEnd,
                    "bottom_start" => StackAlign::BottomStart,
                    "bottom_end" => StackAlign::BottomEnd,
                    "top" => StackAlign::Top,
                    "bottom" => StackAlign::Bottom,
                    "start" => StackAlign::Start,
                    "end" => StackAlign::End,
                    _ => StackAlign::Center,
                };
            }
        }
        StackAlign::Center
    }

    /// Builds the atlas subtree for a windowed `ScrollView`'s list child
    /// (RFC-0005): a leading spacer sized to the rows scrolled off the top, the
    /// materialised rows `win.start..win.end`, then a trailing spacer for the
    /// rows below the window. The two spacers preserve the container's content
    /// extent (so the scroll clamp is exact) and every visible row's position,
    /// while only `end − start` rows are ever laid out. `flat_ids` receives the
    /// same `[container, top-spacer, rows…, bottom-spacer]` order the render pass
    /// walks, keeping the parallel cursor aligned.
    fn build_windowed_list(
        &mut self,
        list_name: &Symbol,
        list_attrs: &[Attr],
        rows: &ChildWalk<'_>,
        win: WindowSpec,
        pools: Pools<'_>,
        flat_ids: &mut Vec<FlatNode>,
    ) -> Result<byard_core::atlas::layout::AtlasNodeId, byard_core::atlas::AtlasError> {
        use byard_core::atlas::layout::LeafSize;
        let top_h = win.top_spacer;
        let bottom_h = win.bottom_spacer;

        let mut child_ids = self.retained.take_children(win.end - win.start + 2);
        let parent = flat_ids.len();
        let opened = self.record_open();
        let top = self.atlas.add_leaf(LeafSize::new(0.0, top_h))?;
        flat_ids.push(FlatNode::leaf(top));
        child_ids.push(top);
        let enclosing = self.anim_slot;
        for row in rows.visible(win) {
            self.anim_slot = row.slot;
            let built = self.build_layout_tree(row.node, pools, flat_ids);
            self.anim_slot = enclosing;
            let id = built?;
            child_ids.push(id);
        }
        let bottom = self.atlas.add_leaf(LeafSize::new(0.0, bottom_h))?;
        flat_ids.push(FlatNode::leaf(bottom));
        child_ids.push(bottom);

        let mut style = self.eval_container_style(list_name.as_str(), list_attrs);
        let slot = self.atlas.next_build_slot();
        self.record_close(opened, list_name.as_str(), list_attrs, &style, slot);
        // Rows are positioned purely by `row_height` (spacing folded in); a flex
        // gap would add phantom space around the spacers and desync the window.
        style.gap = 0.0;
        let id = self.atlas.add_container(style, &child_ids)?;
        self.retained.recycle_children(child_ids);
        FlatNode::enclose(flat_ids, parent, id);
        Ok(id)
    }
}

/// Whether an element writes `align_self: stretch`.
fn is_stretched(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| {
        a.name.as_str() == "align_self"
            && matches!(&a.kind, AttrKind::Prop { value }
                if Interpreter::enum_token(value) == Some("stretch"))
    })
}

/// Whether a `Text` attribute is one of the box ones (`height`, `grow`,
/// padding, margin), as opposed to its text and paint attributes.
fn is_text_box_attr(name: &str) -> bool {
    matches!(
        name,
        "height"
            | "grow"
            | "basis"
            | "p"
            | "padding"
            | "pt"
            | "pr"
            | "pb"
            | "pl"
            | "m"
            | "margin"
            | "mx"
            | "my"
            | "mt"
            | "mr"
            | "mb"
            | "ml"
    )
}

/// The text of a key for a diagnostic.
pub(super) fn key_text(repr: &KeyRepr) -> String {
    fn text(r: &KeyRepr) -> String {
        match r {
            KeyRepr::Int(n) => n.to_string(),
            KeyRepr::Float(b) => f64::from_bits(*b).to_string(),
            KeyRepr::Bool(b) => b.to_string(),
            KeyRepr::Str(s) => format!("\"{s}\""),
            KeyRepr::Seq(v) => format!("({})", v.iter().map(text).collect::<Vec<_>>().join(", ")),
            KeyRepr::Other => "?".to_string(),
        }
    }
    text(repr)
}

#[cfg(test)]
mod child_storage_tests {
    use super::RetainedLayout;

    #[test]
    fn nested_containers_return_the_largest_child_buffer() {
        let mut retained = RetainedLayout::default();
        let outer = retained.take_children(128);
        let storage = outer.as_ptr();
        let inner = retained.take_children(16);
        retained.recycle_children(inner);
        retained.recycle_children(outer);
        let inline = retained.take_children(2);
        assert!(!inline.spilled());
        let next = retained.take_children(128);
        assert!(next.is_empty());
        assert_eq!(next.as_ptr(), storage);
    }
}
