//! The reactive core: read-tracking, Mark-and-Pull, pull-based memos, and
//! structural effects (RFC-0004 in full; RFC-0002 D1/D2).
//!
//! This is the highest-risk Phase 2 module. It implements automatic reactivity
//! as a *read-tracking* layer over a subscription store, exactly as RFC-0004
//! specifies:
//!
//! - A logic-thread-local `CURRENT_SCOPE` names the computation being
//!   evaluated (§2). Every `read_signal`/`read_memo` while a scope is active
//!   records a subscription, so dependency edges are *discovered*, never
//!   declared.
//! - **Mark** (§4) is synchronous and idempotent: a mutation sets dirty bits
//!   and enqueues work, never computing a value. Memos cascade the mark to
//!   their subscribers; bindings/structurals enqueue.
//! - **Pull** (§5) runs once per tick (the consistency boundary): structural
//!   effects first (mounts create new bindings), then value bindings, each at
//!   most once per tick via an epoch guard. Memos are **pull-on-read** (§6),
//!   recomputing lazily against a fully-settled mark set, the glitch-free
//!   diamond solution.
//! - Dynamic dependencies (§3): every (re)evaluation clears the scope's old
//!   subscriptions before re-tracking.
//!
//! ## How computations are plugged in
//!
//! RFC-0004's `walk_expr(scope.expr)` is the eval driver's job (M9). To keep
//! this module testable in isolation against the §"Test fixtures" matrix, a
//! scope's computation is a boxed `FnMut(&mut ReactiveCtx) -> Value` closure
//! (the AST walker, in M9; a plain Rust closure, in these tests). The closure
//! is *taken out* of the context for the duration of its own evaluation, so the
//! borrow checker is satisfied without `RefCell` and a self-read cycle is caught
//! by the `evaluating` trip-wire (§6) rather than aliasing.

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::rc::Rc;

use smallvec::SmallVec;

use super::env::{SignalId, Value};

thread_local! {
    /// The scope currently being evaluated, or `None` outside any scope (and
    /// under [`untrack`]). Logic-thread-local: RFC-0001 §5.1 confines all of
    /// this to one thread, so no atomics or locks are needed.
    static CURRENT_SCOPE: Cell<Option<ScopeId>> = const { Cell::new(None) };
}

/// The scope being evaluated now, for something that has to say which
/// computation it happened in.
pub(crate) fn current_scope() -> Option<ScopeId> {
    CURRENT_SCOPE.with(Cell::get)
}

/// Identifies a reactive scope (value binding, memo, or structural effect).
/// A value binding's id doubles as its RFC-0001 §2.2 dirty-flag target.
///
/// A retired scope's slot is handed out again, so the id carries the
/// **generation** of the slot it was minted for. An id that outlived its scope
/// (a closure captured in a reply that arrives after the screen it belonged to
/// was popped) then names a dead scope and is refused, rather than silently
/// naming whichever scope took the slot next: the failure mode of recycling
/// without it is a wrong value in the wrong place, with nothing to say so.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ScopeId {
    index: u32,
    generation: u32,
}

impl ScopeId {
    /// The slot this id names in the scope arena.
    #[inline]
    const fn index(self) -> usize {
        self.index as usize
    }

    /// An identity of this scope alone, for a node that has no uid of its own
    /// but owns a scope no other does (a `Text`'s content, an `Image`'s source).
    #[inline]
    pub(crate) const fn key(self) -> u64 {
        (1 << 63) | ((self.generation as u64) << 32) | self.index as u64
    }
}

/// Identifies a `RenderFrame` field a value binding projects into. Opaque to
/// the reactive core; the eval driver (M9) maps it to a concrete primitive
/// field.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct FrameTarget(pub u32);

/// Which structural construct a `ScopeKind::Structural` scope drives.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum StructuralKind {
    /// `when cond { … } else { … }`.
    When,
    /// `for item in list { … }`.
    For,
}

/// What a guard binding has to project for the bindings under it to be
/// computed: see [`ReactiveCtx::shown_while`].
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum Shown {
    /// The branch of a `when` taken when its condition is this.
    Branch(bool),
    /// The row at this position of a `for` list.
    Row(usize),
}

impl Shown {
    fn holds(self, value: Option<&Value>) -> bool {
        match self {
            Self::Branch(take) => value.and_then(Value::as_bool).unwrap_or(false) == take,
            Self::Row(at) => {
                let rows = match value {
                    Some(Value::List(items)) => items.len(),
                    Some(Value::Set(set)) => set.items().len(),
                    Some(Value::Map(map)) => map.pairs().len(),
                    _ => 0,
                };
                at < rows
            }
        }
    }
}

/// A computation: re-walked to produce a [`Value`], recording its reads as
/// subscriptions while it runs.
type Compute = Box<dyn FnMut(&mut ReactiveCtx) -> Snapshot>;

/// Lists cross the source, projection and write log boundaries unchanged.
/// Share them until an owned public read. Keep scalars and empty lists inline.
#[derive(Clone, PartialEq)]
pub(super) enum Snapshot {
    Inline(Value),
    List(Rc<Value>),
    /// A record in the immutable list projected for a loop. Only row signals
    /// and the key scratch slot hold this form, never a cached projection.
    Row(Rc<Value>, usize),
}

impl Snapshot {
    pub(super) fn new(value: Value) -> Self {
        if matches!(&value, Value::List(items) if !items.is_empty()) {
            Self::List(Rc::new(value))
        } else {
            Self::Inline(value)
        }
    }

    // A direct binding can outlive its row. Pin only the record it reads.
    fn projection(&self) -> Self {
        match self {
            Self::Row(..) => Self::Inline(self.value().clone()),
            _ => self.clone(),
        }
    }

    pub(super) fn value(&self) -> &Value {
        match self {
            Self::Inline(v) => v,
            Self::List(v) => v,
            Self::Row(list, index) => list
                .as_list()
                .and_then(|v| v.get(*index))
                .unwrap_or(&Value::Unit),
        }
    }
}

fn computation(mut compute: impl FnMut(&mut ReactiveCtx) -> Value + 'static) -> Compute {
    Box::new(move |ctx| Snapshot::new(compute(ctx)))
}

/// Mounts a `when` branch, returning the scope ids it created (so they can be
/// dropped on the next toggle).
type BranchMount = Box<dyn FnMut(&mut ReactiveCtx) -> Vec<ScopeId>>;

/// Mounts one `for` item, returning the scope ids it created.
type ItemMount = Box<dyn FnMut(&mut ReactiveCtx, &Value) -> Vec<ScopeId>>;

/// A recorded dependency edge from a scope to a source it read.
#[derive(Copy, Clone, Eq, PartialEq)]
pub(super) enum Dep {
    Signal(SignalId),
    Memo(ScopeId),
}

/// Per-`when`/`for` mount state, kept outside the scope so it can be taken out
/// during reconciliation without aliasing the scope arena.
enum Mount {
    When {
        then: BranchMount,
        els: Option<BranchMount>,
        active: Option<bool>,
        children: Vec<ScopeId>,
    },
    For {
        item: ItemMount,
        children: Vec<ScopeId>,
    },
}

/// What kind of scope this is, plus its kind-specific state.
enum ScopeKind {
    /// Projects an expression into one `RenderFrame` field.
    ValueBinding {
        target: FrameTarget,
        last_written: Option<Snapshot>,
    },
    /// A `let`/`fn` computed value: pull-based, memoized.
    Memo {
        cache: Snapshot,
        subs: SmallVec<[ScopeId; 4]>,
        evaluating: bool,
    },
    /// A `for`/`when` structural effect.
    Structural { kind: StructuralKind },
}

/// One reactive scope. Liveness is tracked so structural unmount can retire a
/// scope without shifting other scopes' ids.
struct Scope {
    kind: ScopeKind,
    deps: SmallVec<[Dep; 4]>,
    dirty: bool,
    last_epoch: u32,
    eval_count: u32,
    live: bool,
    /// The [`ReactiveCtx::seq`] at which a memo was last evaluated or a value
    /// binding last projected a different value (see [`ReadSet`]).
    changed: u64,
    /// Bumped each time the slot is retired, so a [`ScopeId`] minted for an
    /// earlier occupant no longer matches.
    generation: u32,
    /// The binding that says whether this one is on screen, and what it has
    /// to project for that. `None` for one that always is.
    guard: Option<(ScopeId, Shown)>,
    /// Dirty, and set aside until a guard above it is computed again.
    parked: bool,
}

/// A reactive source: a value plus the scopes subscribed to it.
struct SignalCell {
    value: Snapshot,
    subscribers: SmallVec<[ScopeId; 4]>,
    /// The [`ReactiveCtx::seq`] of the last write (RFC-0068 §5: what a surface
    /// asks to know whether something it read has changed since it drew).
    written: u64,
    /// Bumped each time the slot is given back, so a [`SignalId`] made for an
    /// earlier signal no longer names what is here.
    generation: NonZeroU32,
}

/// A signal that is one field of the record in another, for a control bound to
/// `form.name`. Each holds its own value, and a write to either reaches the
/// other in the same cascade.
struct FieldSignal {
    whole: SignalId,
    /// The names from the record to the field, with dots between.
    path: String,
    part: SignalId,
}

/// The value at `path` of `whole`, taken out of it.
fn into_part(whole: Value, path: &str) -> Option<Value> {
    path.split('.').try_fold(whole, |value, name| {
        let Value::Record(fields) = value else {
            return None;
        };
        let mut fields = fields.into_iter();
        fields
            .find(|(field, _)| field.as_str() == name)
            .map(|(_, value)| value)
    })
}

/// Where the value at `path` of `whole` is.
fn part_mut<'v>(whole: &'v mut Value, path: &str) -> Option<&'v mut Value> {
    path.split('.').try_fold(whole, |value, name| {
        let Value::Record(fields) = value else {
            return None;
        };
        let mut fields = fields.iter_mut();
        fields
            .find(|(field, _)| field.as_str() == name)
            .map(|(_, value)| value)
    })
}

/// What a surface read while it was drawn: one bit per signal and one per scope
/// (a memo or a value binding), by slot. Kept per surface, so that a tick can
/// ask whether anything the surface showed has changed, without walking it
/// (RFC-0068 §5).
#[derive(Clone, Debug, Default)]
pub struct ReadSet {
    signals: Vec<u64>,
    scopes: Vec<u64>,
}

impl ReadSet {
    fn set(words: &mut Vec<u64>, bit: usize) {
        let (w, b) = (bit / 64, bit % 64);
        if words.len() <= w {
            words.resize(w + 1, 0);
        }
        words[w] |= 1 << b;
    }

    fn bits(words: &[u64]) -> impl Iterator<Item = usize> + '_ {
        words.iter().enumerate().flat_map(|(w, &word)| {
            (0..64)
                .filter(move |b| word >> b & 1 == 1)
                .map(move |b| w * 64 + b)
        })
    }

    /// Whether nothing was read.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.signals.iter().chain(&self.scopes).all(|w| *w == 0)
    }
}

/// The reactive context: owns the scope arena, the signal store, the per-tick
/// dirty queues, and the epoch counter (RFC-0004 §12).
#[derive(Default)]
pub struct ReactiveCtx {
    /// A lambda can read a record in a pinned list even if its body pulls
    /// another memo. The caller restores the outer item after nested calls.
    pub(super) list_item: Option<(Rc<Value>, usize)>,
    scopes: Vec<Scope>,
    /// Parallel to `scopes`: each scope's computation, taken out while it runs.
    computes: Vec<Option<Compute>>,
    /// Parallel to `scopes`: structural mount state, present only for
    /// `Structural` scopes.
    mounts: Vec<Option<Mount>>,
    /// Retired slots, reused (last in, first out) before the arena grows. A
    /// screen that is pushed and popped over and over then costs the same
    /// memory the first time and the thousandth.
    free_scopes: Vec<u32>,
    /// Open recordings of the scopes allocated since a
    /// [`push_scope_tracker`](Self::push_scope_tracker). Empty (and a single
    /// `last_mut` check per allocation) unless a lazily lowered subtree is being
    /// lowered.
    trackers: Vec<Vec<ScopeId>>,
    signals: Vec<SignalCell>,
    /// The slots of `signals` that were given back, for the next ones made.
    free_signals: Vec<u32>,
    dirty_bindings: Vec<ScopeId>,
    dirty_structural: Vec<ScopeId>,
    /// The bindings set aside under each guard binding that closed on them.
    waiting: HashMap<ScopeId, Vec<ScopeId>>,
    /// Guards of a `when` that a tool draws with a branch of its choosing
    /// (`Interpreter::force_when`), and that branch: `true` for `then`.
    /// Empty in an app.
    forced_guards: HashMap<ScopeId, bool>,
    epoch: u32,
    /// Observability for the fixtures: how many frame-field writes the last
    /// pull(s) performed (the value-equality cut means an unchanged projection
    /// records nothing).
    frame_writes: Vec<(FrameTarget, Snapshot)>,
    /// Materialize the public owned log only when a caller inspects it.
    inspected_writes: OnceCell<Vec<(FrameTarget, Value)>>,
    /// Cumulative count of *effective* mark visits (a scope dirtied for the
    /// first time), to prove the cascade is idempotent and never exponential.
    mark_effective: u32,
    /// The signals written since [`start_write_log`](Self::start_write_log),
    /// `None` (and no cost beyond the check) when nobody is listening.
    write_log: Option<Vec<SignalId>>,
    /// The signals that are fields of the record another holds.
    fields: Vec<FieldSignal>,
    /// The signals whose changes are asked about, and whether one has changed
    /// since it was asked last, between [`watch_changes`](Self::watch_changes)
    /// on and off.
    watched: Option<(Vec<SignalId>, Vec<SignalId>, bool)>,
    /// What was read since [`start_read_log`](Self::start_read_log), `None`
    /// when nobody is listening.
    read_log: Option<(Vec<SignalId>, Vec<ScopeId>)>,
    /// A counter that moves on every signal write, every memo evaluation and
    /// every value binding that projects something new (RFC-0068 §5). A surface
    /// remembers it when it is drawn, and what it read has changed since if a
    /// read signal or scope carries a larger number.
    seq: u64,
    /// Whether reads are being recorded into `reads`. Off, and one flag test per
    /// read, unless a multi-surface program is drawing a surface.
    watching: Cell<bool>,
    /// What the surface being drawn has read.
    reads: std::cell::RefCell<ReadSet>,
    /// Told when what a scope computed last no longer stands: it is about to
    /// compute again, is set aside as hidden, or is gone.
    superseded: Option<Box<dyn FnMut(ScopeId)>>,
    /// Moves on every signal or scope made and every signal written, so a
    /// caller can tell whether what it ran changed the reactive graph.
    edits: u64,
}

impl ReactiveCtx {
    /// Creates an empty reactive context.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many signals and scopes have been made and signals written so far.
    /// Two equal readings mean nothing in between changed the reactive graph.
    #[must_use]
    pub fn edits(&self) -> u64 {
        self.edits
    }

    // ── construction ────────────────────────────────────────────────────

    /// Calls `told` with a scope whenever what it computed last no longer
    /// stands: it is about to compute again, is set aside as hidden, or is
    /// gone.
    pub(crate) fn on_superseded(&mut self, told: impl FnMut(ScopeId) + 'static) {
        self.superseded = Some(Box::new(told));
    }

    fn supersede(&mut self, s: ScopeId) {
        if let Some(told) = self.superseded.as_mut() {
            told(s);
        }
    }

    /// Allocates a reactive source with `initial` value.
    pub fn create_signal(&mut self, initial: Value) -> SignalId {
        self.edits += 1;
        let value = Snapshot::new(initial);
        if let Some(index) = self.free_signals.pop() {
            let cell = &mut self.signals[index as usize];
            cell.value = value;
            return SignalId {
                index,
                generation: cell.generation,
            };
        }
        let id = SignalId {
            index: self.signals.len() as u32,
            generation: NonZeroU32::MIN,
        };
        self.signals.push(SignalCell {
            value,
            subscribers: SmallVec::new(),
            written: 0,
            generation: id.generation,
        });
        id
    }

    /// Gives `sig` back, whose view has gone: what it holds is let go now, and
    /// the next signal made takes its slot. An id kept of it names nothing from
    /// here on (see [`SignalId`]). Safe to call twice.
    pub(super) fn drop_signal(&mut self, sig: SignalId) {
        let Some(cell) = self.cell_mut(sig) else {
            return;
        };
        cell.value = Snapshot::Inline(Value::Unit);
        cell.subscribers = SmallVec::new();
        cell.generation = cell.generation.checked_add(1).unwrap_or(NonZeroU32::MIN);
        self.edits += 1;
        self.free_signals.push(sig.index);
        // The fields a control was bound to are signals of their own.
        while let Some(at) = self
            .fields
            .iter()
            .position(|f| f.whole == sig || f.part == sig)
        {
            let part = self.fields.swap_remove(at).part;
            self.drop_signal(part);
        }
    }

    /// What `sig` names, unless it was given back.
    fn cell(&self, sig: SignalId) -> Option<&SignalCell> {
        self.signals
            .get(sig.slot())
            .filter(|cell| cell.generation == sig.generation)
    }

    /// [`Self::cell`], to write in.
    fn cell_mut(&mut self, sig: SignalId) -> Option<&mut SignalCell> {
        self.signals
            .get_mut(sig.slot())
            .filter(|cell| cell.generation == sig.generation)
    }

    fn push_scope(
        &mut self,
        kind: ScopeKind,
        compute: Option<Compute>,
        mount: Option<Mount>,
    ) -> ScopeId {
        self.edits += 1;
        let id = if let Some(index) = self.free_scopes.pop() {
            let slot = index as usize;
            let scope = &mut self.scopes[slot];
            scope.kind = kind;
            scope.dirty = true;
            scope.last_epoch = 0;
            scope.eval_count = 0;
            scope.live = true;
            scope.changed = self.seq;
            scope.guard = None;
            scope.parked = false;
            self.computes[slot] = compute;
            self.mounts[slot] = mount;
            ScopeId {
                index,
                generation: scope.generation,
            }
        } else {
            let index = self.scopes.len() as u32;
            self.scopes.push(Scope {
                kind,
                deps: SmallVec::new(),
                dirty: true,
                last_epoch: 0,
                eval_count: 0,
                live: true,
                changed: self.seq,
                generation: 0,
                guard: None,
                parked: false,
            });
            self.computes.push(compute);
            self.mounts.push(mount);
            ScopeId {
                index,
                generation: 0,
            }
        };
        if let Some(tracker) = self.trackers.last_mut() {
            tracker.push(id);
        }
        id
    }

    /// Whether `s` still names the scope it was minted for: the slot is live
    /// *and* has not been retired and reused since.
    #[inline]
    fn is_live(&self, s: ScopeId) -> bool {
        self.scopes
            .get(s.index())
            .is_some_and(|scope| scope.live && scope.generation == s.generation)
    }

    /// The scope `s` names, or `None` if it has been retired.
    #[inline]
    fn scope(&self, s: ScopeId) -> Option<&Scope> {
        self.scopes
            .get(s.index())
            .filter(|scope| scope.live && scope.generation == s.generation)
    }

    /// Starts recording every scope allocated until the matching
    /// [`pop_scope_tracker`](Self::pop_scope_tracker).
    ///
    /// For a subtree that is lowered lazily and discarded as a unit (a route,
    /// a `when` branch, a `for` row): the owner keeps the list and retires it
    /// with the subtree. Trackers nest, and a scope belongs to the innermost
    /// one open when it was allocated, so no scope is ever listed twice.
    pub fn push_scope_tracker(&mut self) {
        self.trackers.push(Vec::new());
    }

    /// Stops the innermost recording and returns what it saw.
    pub fn pop_scope_tracker(&mut self) -> Vec<ScopeId> {
        self.trackers.pop().unwrap_or_default()
    }

    /// Overwrites a signal's value without marking its subscribers.
    ///
    /// For releasing what a signal pinned once nothing can read it: the element
    /// of a `for` row that left the list. Marking would dirty scopes that are
    /// not on screen, to compute a value nobody will look at.
    pub fn reset_signal_silent(&mut self, sig: SignalId, value: Value) {
        if let Some(cell) = self.cell_mut(sig) {
            cell.value = Snapshot::new(value);
        }
    }

    /// Swap a row into or out of the private key slot without marking readers.
    pub(super) fn swap_row(&mut self, sig: SignalId, item: &mut Snapshot) {
        if let Some(cell) = self.cell_mut(sig) {
            std::mem::swap(&mut cell.value, item);
        }
    }

    /// A record slot is current only if it points into this projection.
    /// An equal visible window can otherwise pin a replaced list indefinitely.
    pub(super) fn row_is_current(&self, sig: SignalId, item: &Value) -> bool {
        self.cell(sig).is_some_and(|cell| match &cell.value {
            row @ Snapshot::Row(..) => std::ptr::eq(row.value(), item),
            other => other.value() == item,
        })
    }

    /// A retained row must follow the new list even when its value is equal.
    /// Otherwise a single unchanged record could keep an old list alive.
    pub(super) fn update_row(&mut self, sig: SignalId, item: Snapshot) -> bool {
        if self.peek_signal_ref(sig) == item.value() {
            if let Some(cell) = self.cell_mut(sig) {
                cell.value = item;
            }
            return false;
        }
        self.write_snapshot(sig, item);
        true
    }

    /// A leaving row draws its former value until the animation completes.
    pub(super) fn detach_row(&mut self, sig: SignalId) {
        if let Some(cell) = self.cell_mut(sig) {
            if matches!(cell.value, Snapshot::Row(..)) {
                cell.value = cell.value.projection();
            }
        }
    }

    /// Opens a computed memo (`let`/`fn`). Starts dirty: its first read
    /// computes it.
    pub fn open_memo(
        &mut self,
        compute: impl FnMut(&mut ReactiveCtx) -> Value + 'static,
    ) -> ScopeId {
        self.push_scope(
            ScopeKind::Memo {
                cache: Snapshot::Inline(Value::Unit),
                subs: SmallVec::new(),
                evaluating: false,
            },
            Some(computation(compute)),
            None,
        )
    }

    /// Opens a value binding projecting `compute` into `target`. Enqueued dirty
    /// so the next [`ReactiveCtx::pull`] evaluates it.
    pub fn open_value_binding(
        &mut self,
        target: FrameTarget,
        compute: impl FnMut(&mut ReactiveCtx) -> Value + 'static,
    ) -> ScopeId {
        self.open_projection(target, computation(compute))
    }

    /// Pin a source while a lambda or index expression re-enters the interpreter.
    pub(super) fn source_snapshot(&mut self, source: Dep) -> &Snapshot {
        match source {
            Dep::Signal(sig) => self.signal_snapshot(sig),
            Dep::Memo(m) => self.memo_snapshot(m),
        }
    }

    pub(super) fn current_item(&self) -> Option<&Value> {
        let (list, index) = self.list_item.as_ref()?;
        list.as_list()?.get(*index)
    }

    /// A bare source needs the same dependency tracking as an expression,
    /// but can pass its immutable list straight to the projection.
    pub(super) fn bind_source(&mut self, target: FrameTarget, source: &Value) -> Option<ScopeId> {
        let compute: Compute = match *source {
            Value::Signal(sig) => Box::new(move |ctx| ctx.signal_snapshot(sig).projection()),
            Value::Memo(m) => Box::new(move |ctx| ctx.memo_snapshot(m).clone()),
            _ => return None,
        };
        Some(self.open_projection(target, compute))
    }

    fn open_projection(&mut self, target: FrameTarget, compute: Compute) -> ScopeId {
        let id = self.push_scope(
            ScopeKind::ValueBinding {
                target,
                last_written: None,
            },
            Some(compute),
            None,
        );
        self.dirty_bindings.push(id);
        id
    }

    /// Opens a `when` structural effect. `cond` evaluates the condition; `then`
    /// / `els` mount the corresponding branch.
    pub fn open_when(
        &mut self,
        cond: impl FnMut(&mut ReactiveCtx) -> Value + 'static,
        then: impl FnMut(&mut ReactiveCtx) -> Vec<ScopeId> + 'static,
        els: Option<BranchMount>,
    ) -> ScopeId {
        let id = self.push_scope(
            ScopeKind::Structural {
                kind: StructuralKind::When,
            },
            Some(computation(cond)),
            Some(Mount::When {
                then: Box::new(then),
                els,
                active: None,
                children: Vec::new(),
            }),
        );
        self.dirty_structural.push(id);
        id
    }

    /// Opens a `for` structural effect. `iter` evaluates the list; `item` mounts
    /// one child per element.
    pub fn open_for(
        &mut self,
        iter: impl FnMut(&mut ReactiveCtx) -> Value + 'static,
        item: impl FnMut(&mut ReactiveCtx, &Value) -> Vec<ScopeId> + 'static,
    ) -> ScopeId {
        let id = self.push_scope(
            ScopeKind::Structural {
                kind: StructuralKind::For,
            },
            Some(computation(iter)),
            Some(Mount::For {
                item: Box::new(item),
                children: Vec::new(),
            }),
        );
        self.dirty_structural.push(id);
        id
    }

    /// Computes the value bindings among `scopes` only while the binding
    /// `guard` projects what `shown` says, and the guards above it do too.
    ///
    /// For a subtree that is kept lowered while it is not on screen: the
    /// branch a `when` is not taking, a row past the end of a `for` list. Its
    /// bindings would otherwise be computed on every write they read, for
    /// nobody, against a state the condition that hides them rules out. While
    /// hidden they keep their last values, which is what a branch or a row on
    /// its way out is drawn with.
    pub fn shown_while(&mut self, scopes: &[ScopeId], guard: ScopeId, shown: Shown) {
        for &s in scopes {
            if !self.is_live(s) || s == guard {
                continue;
            }
            let scope = &mut self.scopes[s.index()];
            if !matches!(scope.kind, ScopeKind::ValueBinding { .. }) {
                continue;
            }
            scope.guard = Some((guard, shown));
            // Asked again under the new guard.
            self.unpark(s);
        }
    }

    /// Opens the `when` guard `guard` on the branch `take` (`true` for
    /// `then`) whatever it projects, or, for `None`, goes back to what it
    /// projects. The bindings it set aside are asked again, so the branch it
    /// now shows is brought up to date on the next pull.
    pub fn force_guard(&mut self, guard: ScopeId, take: Option<bool>) {
        match take {
            Some(take) => {
                self.forced_guards.insert(guard, take);
            }
            None => {
                self.forced_guards.remove(&guard);
            }
        }
        if let Some(waiting) = self.waiting.remove(&guard) {
            for w in waiting {
                self.unpark(w);
            }
        }
    }

    /// Queues `s` again if it was set aside.
    fn unpark(&mut self, s: ScopeId) {
        if self.is_live(s) && self.scopes[s.index()].parked {
            self.scopes[s.index()].parked = false;
            self.dirty_bindings.push(s);
        }
    }

    /// Replaces a scope's computation (used by the cycle fixture and by
    /// hot-reload). Marks the scope dirty.
    pub fn set_compute(
        &mut self,
        s: ScopeId,
        compute: impl FnMut(&mut ReactiveCtx) -> Value + 'static,
    ) {
        self.computes[s.index()] = Some(computation(compute));
        self.scopes[s.index()].dirty = true;
    }

    // ── reads (tracking-aware) ──────────────────────────────────────────

    /// Reads a signal, subscribing the current scope (if any) to it (§2).
    pub fn read_signal(&mut self, sig: SignalId) -> Value {
        self.read_signal_ref(sig).clone()
    }

    /// Track the read even when only a field of the signal is needed.
    pub(super) fn read_signal_ref(&mut self, sig: SignalId) -> &Value {
        self.signal_snapshot(sig).value()
    }

    fn signal_snapshot(&mut self, sig: SignalId) -> &Snapshot {
        if let Some((signals, _)) = &mut self.read_log {
            signals.push(sig);
        }
        if self.watching.get() {
            ReadSet::set(&mut self.reads.get_mut().signals, sig.slot());
        }
        // One whose view has gone reads as nothing (see [`SignalId`]).
        if self.cell(sig).is_none() {
            return &Snapshot::Inline(Value::Unit);
        }
        if let Some(s) = CURRENT_SCOPE.with(Cell::get) {
            self.subscribe_signal(sig, s);
            self.record_dep(s, Dep::Signal(sig));
        }
        &self.signals[sig.slot()].value
    }

    /// Reads a memo, subscribing the current scope to it and pulling it on
    /// demand if dirty (§6).
    pub fn read_memo(&mut self, m: ScopeId) -> Value {
        self.read_memo_ref(m).clone()
    }

    /// Pull and track the memo before borrowing its current value.
    pub(super) fn read_memo_ref(&mut self, m: ScopeId) -> &Value {
        self.memo_snapshot(m).value()
    }

    fn memo_snapshot(&mut self, m: ScopeId) -> &Snapshot {
        if let Some((_, memos)) = &mut self.read_log {
            memos.push(m);
        }
        if self.watching.get() {
            ReadSet::set(&mut self.reads.get_mut().scopes, m.index());
        }
        // A memo whose screen has been popped reads as nothing, never as the
        // scope that has since taken its slot (see [`ScopeId`]).
        if !self.is_live(m) {
            return &Snapshot::Inline(Value::Unit);
        }
        if let Some(s) = CURRENT_SCOPE.with(Cell::get) {
            self.subscribe_memo(m, s);
            self.record_dep(s, Dep::Memo(m));
        }
        let dirty = self.scopes[m.index()].dirty;
        if dirty {
            if let ScopeKind::Memo { evaluating, .. } = &self.scopes[m.index()].kind {
                debug_assert!(!evaluating, "reactive cycle through memo {m:?}");
            }
            self.set_memo_evaluating(m, true);
            let v = self.evaluate_scope(m);
            self.set_memo_cache(m, v);
            self.seq += 1;
            self.scopes[m.index()].changed = self.seq;
            self.scopes[m.index()].dirty = false;
            self.set_memo_evaluating(m, false);
        }
        match &self.scopes[m.index()].kind {
            ScopeKind::Memo { cache, .. } => cache,
            _ => &Snapshot::Inline(Value::Unit),
        }
    }

    // ── mutation: the mark cascade (§4) ─────────────────────────────────

    /// Reads a signal's current value **without** tracking, for mutation
    /// l-values (`count++`) and other actions that are not reactive
    /// projections.
    #[must_use]
    pub fn peek_signal(&self, sig: SignalId) -> Value {
        self.peek_signal_ref(sig).clone()
    }

    /// Compare a slot without subscribing to it or copying its contents.
    pub(super) fn peek_signal_ref(&self, sig: SignalId) -> &Value {
        self.cell(sig)
            .map_or(&Value::Unit, |cell| cell.value.value())
    }

    /// Writes a new value to a signal and runs the synchronous mark cascade
    /// (the mutation entry point).
    pub fn write_signal(&mut self, sig: SignalId, value: Value) {
        self.write_snapshot(sig, Snapshot::new(value));
    }

    /// The signal that is the field at `path` of the record `whole` holds, if
    /// it has one.
    pub(super) fn field_signal(&mut self, whole: SignalId, path: String) -> Option<SignalId> {
        let mut known = self.fields.iter();
        if let Some(field) = known.find(|f| f.whole == whole && f.path == path) {
            return Some(field.part);
        }
        let value = into_part(self.peek_signal(whole), &path)?;
        let part = self.create_signal(value);
        self.fields.push(FieldSignal { whole, path, part });
        Some(part)
    }

    fn write_snapshot(&mut self, sig: SignalId, value: Snapshot) {
        self.store(sig, value);
        if self.fields.is_empty() {
            return;
        }
        let mut whole = sig;
        if let Some(at) = self.fields.iter().position(|f| f.part == sig) {
            whole = self.fields[at].whole;
            let (mut record, value) = (self.peek_signal(whole), self.peek_signal(sig));
            if let Some(place) = part_mut(&mut record, &self.fields[at].path) {
                *place = value;
                self.store(whole, Snapshot::new(record));
            }
        }
        for at in 0..self.fields.len() {
            let field = &self.fields[at];
            if field.whole != whole {
                continue;
            }
            let part = field.part;
            let value = into_part(self.peek_signal(whole), &field.path).unwrap_or(Value::Unit);
            if *self.peek_signal_ref(part) != value {
                self.store(part, Snapshot::new(value));
            }
        }
    }

    fn store(&mut self, sig: SignalId, value: Snapshot) {
        // One whose view has gone is written by nobody.
        if self.cell(sig).is_none() {
            return;
        }
        self.edits += 1;
        if let Some(log) = &mut self.write_log {
            log.push(sig);
        }
        self.seq += 1;
        let cell = &mut self.signals[sig.slot()];
        if let Some((vars, stores, changed)) = &mut self.watched {
            // Told apart by what is written of them: `-0.0` is not `0.0`, and
            // `NaN` is itself.
            *changed |= (vars.contains(&sig) || stores.contains(&sig))
                && format!("{:?}", cell.value.value()) != format!("{:?}", value.value());
        }
        cell.value = value;
        cell.written = self.seq;
        self.mark(sig);
    }

    /// Starts or stops noticing writes that change a watched signal.
    pub(super) fn watch_changes(&mut self, on: bool) {
        self.watched = on.then(Default::default);
    }

    /// Watches `sig`, while changes are noticed.
    pub(super) fn watch_signal(&mut self, sig: SignalId) {
        if let Some((vars, _, _)) = &mut self.watched {
            vars.push(sig);
        }
    }

    /// Watches a store field signal for change notifications without including
    /// it in `watched()` (which reports only view `var` slots).
    pub(super) fn watch_store_signal(&mut self, sig: SignalId) {
        if let Some((_, stores, _)) = &mut self.watched {
            stores.push(sig);
        }
    }

    /// The signals watched, in the order they were made.
    pub(super) fn watched(&self) -> &[SignalId] {
        self.watched.as_ref().map_or(&[], |(vars, _, _)| vars)
    }

    /// Whether a watched signal changed since the last call.
    pub(super) fn take_changed(&mut self) -> bool {
        self.watched
            .as_mut()
            .is_some_and(|(_, _, changed)| std::mem::take(changed))
    }

    /// Starts recording the signals and memos read, until
    /// [`take_read_log`](Self::take_read_log).
    pub fn start_read_log(&mut self) {
        self.read_log = Some((Vec::new(), Vec::new()));
    }

    /// Stops recording and returns the signals and memos read.
    pub fn take_read_log(&mut self) -> (Vec<SignalId>, Vec<ScopeId>) {
        self.read_log.take().unwrap_or_default()
    }

    /// Starts recording which signals are written, until
    /// [`take_write_log`](Self::take_write_log).
    pub fn start_write_log(&mut self) {
        self.write_log = Some(Vec::new());
    }

    /// Stops recording and returns the signals written since it started.
    pub fn take_write_log(&mut self) -> Vec<SignalId> {
        self.write_log.take().unwrap_or_default()
    }

    /// Whether the computation `scope` reads, however far down its memos go,
    /// any of `sigs`.
    #[must_use]
    pub fn memo_reads_any(&self, scope: ScopeId, sigs: &[SignalId]) -> bool {
        let mut stack = vec![scope];
        let mut seen = 0_u32;
        while let Some(s) = stack.pop() {
            // A chain of memos is short; this bounds a pathological graph.
            seen += 1;
            if seen > 256 || !self.is_live(s) {
                continue;
            }
            for dep in &self.scopes[s.index()].deps {
                match dep {
                    Dep::Signal(sig) if sigs.contains(sig) => return true,
                    Dep::Signal(_) => {}
                    Dep::Memo(m) => stack.push(*m),
                }
            }
        }
        false
    }

    /// Marks every subscriber of `sig` dirty (§4).
    pub fn mark(&mut self, sig: SignalId) {
        // By its place, since marking a scope reads the whole graph. It changes
        // nobody's subscribers.
        let mut at = 0;
        while let Some(&s) = self.cell(sig).and_then(|cell| cell.subscribers.get(at)) {
            self.mark_scope(s);
            at += 1;
        }
    }

    fn mark_scope(&mut self, s: ScopeId) {
        if !self.is_live(s) {
            return;
        }
        {
            let scope = &mut self.scopes[s.index()];
            if scope.dirty {
                return; // IDEMPOTENT, stop re-traversal (D1)
            }
            scope.dirty = true;
        }
        self.mark_effective += 1;
        // Extract the cascade target into owned data before recursing, so no
        // borrow of `self.scopes` is held across the recursive `mark_scope`.
        let memo_subs: Option<SmallVec<[ScopeId; 4]>> = match &self.scopes[s.index()].kind {
            ScopeKind::ValueBinding { .. } => {
                self.dirty_bindings.push(s);
                None
            }
            ScopeKind::Structural { .. } => {
                self.dirty_structural.push(s);
                None
            }
            ScopeKind::Memo { subs, .. } => Some(subs.clone()),
        };
        if let Some(subs) = memo_subs {
            for sub in subs {
                self.mark_scope(sub); // cascade; memo not recomputed here
            }
        }
    }

    // ── the tick: begin + pull (§5) ─────────────────────────────────────

    /// Begins a tick, bumping the epoch. Each dirty scope evaluates at most
    /// once per epoch.
    pub fn begin_tick(&mut self) -> u32 {
        self.epoch += 1;
        self.frame_writes.clear();
        self.inspected_writes.take();
        self.epoch
    }

    /// Pulls all dirty scopes for `epoch`: structural effects first (their
    /// mounts create new bindings), then value bindings, each guarded to one
    /// evaluation per epoch. The frame write is value-equality–gated (§5/§7).
    pub fn pull(&mut self, epoch: u32) {
        // RFC-0030 §I1, the reactive tick itself: memo re-evaluation,
        // structural reconciliation and frame projection. Declared on `pull`
        // rather than on `Interpreter::tick` so every driver is covered by
        // construction, including the fixpoint re-pulls that
        // `Interpreter::render` performs while structure settles (those nest
        // one level down, and the depth field keeps the frame total honest).
        byard_core::profile_scope!("interp.tick", byard_core::telemetry::ScopeKind::Interpreter);
        // Drained rather than taken: this releases the borrow on `self` so
        // the reconcile below can have it, and it leaves `dirty_structural`
        // holding its capacity for the next tick. `mem::take`, which clippy
        // suggests here, would move that capacity into a local and drop it,
        // making the hot tick reallocate every frame.
        #[allow(clippy::drain_collect)]
        let structural: Vec<ScopeId> = self.dirty_structural.drain(..).collect();
        for s in structural {
            self.reconcile_structural(s, epoch);
        }
        // Reconciliation may have enqueued freshly-mounted bindings; process the
        // queue in FIFO order (so `for` children project in list order) and keep
        // going as it grows, until the whole tick settles.
        let mut i = 0;
        while i < self.dirty_bindings.len() {
            let s = self.dirty_bindings[i];
            i += 1;
            self.pull_binding(s, epoch);
        }
        self.dirty_bindings.clear();
    }

    /// Computes the binding `s` now if it never was. A branch, a row or a screen
    /// lowered in the middle of a frame is gone into at once, and what is drawn
    /// in it is decided by its values, not by their not being there yet.
    pub(super) fn compute_first(&mut self, s: ScopeId) {
        if self.projected_snapshot(s).is_none() {
            self.pull_binding(s, self.epoch);
        }
    }

    /// Computes the queued binding `s`, unless it is hidden.
    fn pull_binding(&mut self, s: ScopeId, epoch: u32) {
        // A scope retired after it was queued is skipped, and so is a stale
        // entry for a slot that has been reused since: the id's generation
        // no longer matches, so the new occupant is not run under it.
        if !self.is_live(s) {
            return;
        }
        let scope = &self.scopes[s.index()];
        if scope.last_epoch == epoch || scope.parked {
            return; // EPOCH GUARD (D1)
        }
        if let Some(closed) = self.hidden_by(s, epoch) {
            self.supersede(s);
            self.scopes[s.index()].parked = true;
            self.waiting.entry(closed).or_default().push(s);
            return;
        }
        self.scopes[s.index()].last_epoch = epoch;
        let v = self.evaluate_scope(s);
        self.write_frame_field(s, v);
        self.scopes[s.index()].dirty = false;
        // What it hides is asked again.
        if let Some(waiting) = self.waiting.remove(&s) {
            for w in waiting {
                self.unpark(w);
            }
        }
    }

    /// The outermost guard that is closed on `s`, or `None` when `s` is on
    /// screen. The guards on the way are brought up to date first.
    fn hidden_by(&mut self, s: ScopeId, epoch: u32) -> Option<ScopeId> {
        let (guard, shown) = self.scopes[s.index()].guard?;
        if !self.is_live(guard) {
            return None;
        }
        if let Some(outer) = self.hidden_by(guard, epoch) {
            return Some(outer);
        }
        if self.scopes[guard.index()].dirty {
            self.pull_binding(guard, epoch);
        }
        // An app forces nothing: it does not hash the guard to find out.
        let forced = if self.forced_guards.is_empty() {
            None
        } else {
            self.forced_guards.get(&guard).copied()
        };
        let open = match (shown, forced) {
            (Shown::Branch(take), Some(forced)) => take == forced,
            // Read where it is: a copy of a long list for each binding of
            // each of its rows would cost the square of its length.
            _ => shown.holds(self.projected(guard)),
        };
        (!open).then_some(guard)
    }

    /// What the value binding `s` last projected.
    fn projected(&self, s: ScopeId) -> Option<&Value> {
        self.projected_snapshot(s).map(Snapshot::value)
    }

    fn projected_snapshot(&self, s: ScopeId) -> Option<&Snapshot> {
        match &self.scope(s)?.kind {
            ScopeKind::ValueBinding { last_written, .. } => last_written.as_ref(),
            _ => None,
        }
    }

    fn write_frame_field(&mut self, s: ScopeId, v: Snapshot) {
        let target = match &self.scopes[s.index()].kind {
            ScopeKind::ValueBinding { target, .. } => *target,
            _ => return,
        };
        let changed = match &self.scopes[s.index()].kind {
            ScopeKind::ValueBinding { last_written, .. } => last_written.as_ref() != Some(&v),
            _ => false,
        };
        if changed {
            // value-equality cut: unchanged projection writes nothing (§7).
            if let ScopeKind::ValueBinding { last_written, .. } = &mut self.scopes[s.index()].kind {
                *last_written = Some(v.clone());
            }
            self.seq += 1;
            self.scopes[s.index()].changed = self.seq;
            self.inspected_writes.take();
            self.frame_writes.push((target, v));
        }
    }

    // ── scope evaluation with dynamic-dep clearing (§3) ─────────────────

    fn evaluate_scope(&mut self, s: ScopeId) -> Snapshot {
        self.supersede(s);
        self.clear_deps(s);
        let Some(mut compute) = self.computes[s.index()].take() else {
            return Snapshot::Inline(Value::Unit);
        };
        let prev = CURRENT_SCOPE.replace(Some(s));
        let value = compute(self);
        CURRENT_SCOPE.set(prev);
        self.computes[s.index()] = Some(compute);
        self.scopes[s.index()].eval_count += 1;
        value
    }

    /// Removes `s` from each of its dependencies' subscriber lists, then empties
    /// its dep set (§3).
    fn clear_deps(&mut self, s: ScopeId) {
        let deps = std::mem::take(&mut self.scopes[s.index()].deps);
        for dep in &deps {
            match dep {
                Dep::Signal(sig) => {
                    if let Some(cell) = self.cell_mut(*sig) {
                        cell.subscribers.retain(|x| *x != s);
                    }
                }
                Dep::Memo(m) => {
                    if let ScopeKind::Memo { subs, .. } = &mut self.scopes[m.index()].kind {
                        subs.retain(|x| *x != s);
                    }
                }
            }
        }
    }

    // ── structural reconciliation (§8) ──────────────────────────────────

    fn reconcile_structural(&mut self, s: ScopeId, epoch: u32) {
        if !self.is_live(s) || self.scopes[s.index()].last_epoch == epoch {
            return;
        }
        self.scopes[s.index()].last_epoch = epoch;
        let kind = match &self.scopes[s.index()].kind {
            ScopeKind::Structural { kind } => *kind,
            _ => return,
        };
        let value = self.evaluate_scope(s);
        self.scopes[s.index()].dirty = false;

        let Some(mut mount) = self.mounts[s.index()].take() else {
            return;
        };
        match (&mut mount, kind) {
            (
                Mount::When {
                    then,
                    els,
                    active,
                    children,
                },
                StructuralKind::When,
            ) => {
                let take = value.value().as_bool().unwrap_or(false);
                if *active != Some(take) {
                    for child in children.drain(..) {
                        self.drop_scope(child);
                    }
                    *active = Some(take);
                    *children = if take {
                        then(self)
                    } else if let Some(els) = els {
                        els(self)
                    } else {
                        Vec::new()
                    };
                }
            }
            (Mount::For { item, children }, StructuralKind::For) => {
                // Phase 2 coarse reconciliation (D7): drop all, rebuild.
                for child in children.drain(..) {
                    self.drop_scope(child);
                }
                for it in value.value().as_list().unwrap_or_default() {
                    let mut mounted = item(self, it);
                    children.append(&mut mounted);
                }
            }
            _ => {}
        }
        self.mounts[s.index()] = Some(mount);
    }

    /// Retires a scope: clears its subscriptions (so no `Signal` or memo keeps a
    /// stale link), drops any structural children recursively, releases whatever
    /// value it had cached, and hands the slot back for the next allocation to
    /// reuse. The §4.2 grid entry removal is the eval driver's job; here we
    /// guarantee no leaked reactive subscription and no unbounded growth (§8).
    ///
    /// Idempotent, and safe to call with an id that is already retired: the
    /// generation tells a dead id from the live scope that took its slot.
    ///
    /// Everything that can point at a scope is undone here, because a slot that
    /// is reused while something still points at it fires the new occupant under
    /// the old one's name: the scopes it read (their `subs`), the scopes that read
    /// it (their `deps`, if it is a memo), and the signals it subscribed to. The
    /// dirty queues are not purged (a linear scan per retired scope); an entry
    /// left in them carries the old generation and is skipped when they drain.
    pub fn drop_scope(&mut self, s: ScopeId) {
        if !self.is_live(s) {
            return;
        }
        // Recursively drop structural children first.
        if let Some(Mount::When { children, .. } | Mount::For { children, .. }) =
            self.mounts[s.index()].as_mut()
        {
            let children = std::mem::take(children);
            for child in children {
                self.drop_scope(child);
            }
        }
        self.supersede(s);
        self.clear_deps(s);
        // If this scope was a memo, the scopes that read it still list it as a
        // dependency; take it off them, or their next `clear_deps` would reach
        // into whichever scope the slot holds by then.
        if let ScopeKind::Memo { subs, .. } = &mut self.scopes[s.index()].kind {
            let subs = std::mem::take(subs);
            for sub in subs {
                if let Some(reader) = self.scopes.get_mut(sub.index()) {
                    if reader.generation == sub.generation {
                        reader.deps.retain(|d| *d != Dep::Memo(s));
                    }
                }
            }
        }
        let scope = &mut self.scopes[s.index()];
        // Replaced, not just flagged dead: a memo's cache or a binding's last
        // value can be a whole list or record.
        scope.kind = ScopeKind::Memo {
            cache: Snapshot::Inline(Value::Unit),
            subs: SmallVec::new(),
            evaluating: false,
        };
        scope.deps = SmallVec::new();
        scope.dirty = false;
        scope.live = false;
        scope.generation = scope.generation.wrapping_add(1);
        self.computes[s.index()] = None;
        self.mounts[s.index()] = None;
        self.free_scopes.push(s.index);
        self.forced_guards.remove(&s);
        // Nothing waits on a guard that is gone.
        if let Some(waiting) = self.waiting.remove(&s) {
            for w in waiting {
                self.unpark(w);
            }
        }
    }

    // ── small helpers ───────────────────────────────────────────────────

    fn subscribe_signal(&mut self, sig: SignalId, s: ScopeId) {
        if let Some(cell) = self.cell_mut(sig) {
            if !cell.subscribers.contains(&s) {
                cell.subscribers.push(s);
            }
        }
    }

    fn subscribe_memo(&mut self, m: ScopeId, s: ScopeId) {
        if let ScopeKind::Memo { subs, .. } = &mut self.scopes[m.index()].kind {
            if !subs.contains(&s) {
                subs.push(s);
            }
        }
    }

    fn record_dep(&mut self, s: ScopeId, dep: Dep) {
        let deps = &mut self.scopes[s.index()].deps;
        if !deps.contains(&dep) {
            deps.push(dep);
        }
    }

    fn set_memo_evaluating(&mut self, m: ScopeId, v: bool) {
        if let ScopeKind::Memo { evaluating, .. } = &mut self.scopes[m.index()].kind {
            *evaluating = v;
        }
    }

    fn set_memo_cache(&mut self, m: ScopeId, v: Snapshot) {
        if let ScopeKind::Memo { cache, .. } = &mut self.scopes[m.index()].kind {
            *cache = v;
        }
    }

    // ── escape hatch + metadata (§9, §10) ───────────────────────────────

    /// Whether a scope read at least one source on its last evaluation, the
    /// D3 "is this `let`/`fn` reactive?" signal (§10), recorded in a side-table,
    /// never on the AST.
    #[must_use]
    pub fn deps_nonempty(&self, s: ScopeId) -> bool {
        self.scope(s).is_some_and(|scope| !scope.deps.is_empty())
    }

    // ── observability (tests) ───────────────────────────────────────────

    /// Whether `s` is waiting to be recomputed: something it read was written
    /// since it last ran.
    #[must_use]
    pub fn is_dirty(&self, s: ScopeId) -> bool {
        self.scope(s).is_some_and(|scope| scope.dirty)
    }

    /// How many times `s` has been evaluated since creation.
    #[must_use]
    pub fn eval_count(&self, s: ScopeId) -> u32 {
        self.scope(s).map_or(0, |scope| scope.eval_count)
    }

    /// Number of frame-field writes performed since the last
    /// [`ReactiveCtx::begin_tick`] (an unchanged projection records none).
    #[must_use]
    pub fn frame_write_count(&self) -> usize {
        self.frame_writes.len()
    }

    /// Number of scopes currently subscribed to `sig` (leak check for §7/§8).
    #[must_use]
    pub fn signal_subscriber_count(&self, sig: SignalId) -> usize {
        self.cell(sig).map_or(0, |cell| cell.subscribers.len())
    }

    /// The counter every write, memo evaluation and new projection moves
    /// (see [`ReadSet`]).
    #[must_use]
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Starts recording what is read into a fresh [`ReadSet`], until
    /// [`take_reads`](Self::take_reads). A multi-surface program does this
    /// around the drawing of each surface (RFC-0068 §5).
    pub fn watch_reads(&mut self) {
        *self.reads.get_mut() = ReadSet::default();
        self.watching.set(true);
    }

    /// Stops recording and returns what was read.
    pub fn take_reads(&mut self) -> ReadSet {
        self.watching.set(false);
        std::mem::take(self.reads.get_mut())
    }

    /// Records that the value binding or memo `s` was read, for a reader that
    /// cannot take `&mut self` (a binding's projected value is read through
    /// `&self`).
    pub fn note_scope_read(&self, s: ScopeId) {
        if self.watching.get() {
            ReadSet::set(&mut self.reads.borrow_mut().scopes, s.index());
        }
    }

    /// Whether anything in `set` has changed since `since` (a [`seq`](Self::seq)
    /// taken when it was read): a signal written, a memo evaluated or waiting to
    /// be, a binding that now projects something else.
    #[must_use]
    pub fn reads_changed_since(&self, set: &ReadSet, since: u64) -> bool {
        ReadSet::bits(&set.signals).any(|i| self.signals.get(i).is_some_and(|c| c.written > since))
            || ReadSet::bits(&set.scopes).any(|i| {
                self.scopes.get(i).is_some_and(|sc| {
                    sc.live
                        && (sc.changed > since
                            || (sc.dirty && matches!(sc.kind, ScopeKind::Memo { .. })))
                })
            })
    }

    /// The most recently projected value of a value binding (its `last_written`).
    #[must_use]
    pub fn binding_value(&self, s: ScopeId) -> Option<Value> {
        self.binding_ref(s).cloned()
    }

    /// Borrow the projection with the same read tracking as an owned read.
    pub(super) fn binding_ref(&self, s: ScopeId) -> Option<&Value> {
        self.binding_snapshot(s).map(Snapshot::value)
    }

    pub(super) fn binding_snapshot(&self, s: ScopeId) -> Option<&Snapshot> {
        self.note_scope_read(s);
        self.projected_snapshot(s)
    }

    /// Monotonic change sequence of `s`'s last projected value update.
    pub(super) fn scope_changed(&self, s: ScopeId) -> u64 {
        self.scope(s).map_or(0, |sc| sc.changed)
    }

    /// Returns a zero-copy `Snapshot::Row` handle pointing into list binding `s`.
    pub(super) fn list_row_snapshot(&self, s: ScopeId, index: usize) -> Option<Snapshot> {
        match self.projected_snapshot(s)? {
            Snapshot::List(list) if list.as_list().is_some_and(|v| index < v.len()) => {
                Some(Snapshot::Row(Rc::clone(list), index))
            }
            _ => None,
        }
    }

    /// The frame-field writes performed since the last
    /// [`ReactiveCtx::begin_tick`].
    #[must_use]
    pub fn frame_writes(&self) -> &[(FrameTarget, Value)] {
        self.inspected_writes.get_or_init(|| {
            self.frame_writes
                .iter()
                .map(|(target, snapshot)| (*target, snapshot.value().clone()))
                .collect()
        })
    }

    /// Cumulative count of *effective* mark visits (each scope dirtied once),
    /// proving the cascade is idempotent (fixture 2).
    #[must_use]
    pub fn mark_effective_visits(&self) -> u32 {
        self.mark_effective
    }

    /// How many scope slots the arena has ever needed: its high-water mark. A
    /// retired slot is reused before this grows, so a screen pushed and popped
    /// repeatedly leaves it where the first push put it.
    #[must_use]
    pub fn scope_slot_count(&self) -> usize {
        self.scopes.len()
    }

    /// How many scopes are alive right now.
    #[must_use]
    pub fn live_scope_count(&self) -> usize {
        self.scopes.len() - self.free_scopes.len()
    }

    /// How many signals there have been at once, at most: one that is given back
    /// leaves its slot to the next. It is here so a test can say what a feature
    /// costs in them.
    #[must_use]
    pub fn signal_count(&self) -> usize {
        self.signals.len()
    }
}

/// Evaluates `thunk` with read-tracking suspended (`CURRENT_SCOPE = None`), so
/// `read_signal`/`read_memo` inside install no subscription, then restores the
/// previous scope, correctly nested, even on unwind (§9 / D2).
pub fn untrack<R>(thunk: impl FnOnce() -> R) -> R {
    struct Restore(Option<ScopeId>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT_SCOPE.set(self.0);
        }
    }
    let _guard = Restore(CURRENT_SCOPE.replace(None));
    thunk()
}

#[cfg(test)]
mod tests;
