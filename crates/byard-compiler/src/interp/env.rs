//! Per-`View` binding environment and `inject` resolution (RFC-0002 §"Dev-mode
//! interpreter, values").
//!
//! [`Env`] is a flat list of bindings walked in **reverse** so shadowing is
//! free. What was in sight at a place is kept as a [`Scope`], shared by all that
//! was written there, and put back as one entry. It is allocated once per `View` instance and never truncated until
//! the View's `ViewArena` drops, nothing below the `View` level introduces a
//! scope (nested elements share the View's single `Env`), so a binding pushed
//! while evaluating one element stays visible to the next.
//!
//! `inject T as name` is a runtime, React-Context-style lookup: it walks a
//! parent-pointer chain of ancestor `Env` references, returning the nearest
//! ambient value provided for `T`, or [`CompileError::UnresolvedInject`] if no
//! ancestor provides one.

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::sync::Arc;

use smallvec::SmallVec;

use super::reactive::ScopeId;
use crate::diagnostics::{CompileError, Span};
use crate::symbol::Symbol;

pub use byard_core::bridge::ControllerId;

/// An opaque handle to a lambda's AST subtree, held in a side-table by the eval
/// driver (M9). Lambdas are **never** Rust closures (RFC-0002): a `Value::Fn`
/// names an AST node, re-walked when the bound event fires or an iterator
/// applies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AstId(pub u32);

/// An opaque handle to a reactive source (`Signal`) allocated in the View's
/// arena and stored in the reactive context (M8). Kept as an id rather than an
/// embedded `Signal<'a, _>` so [`Value`] carries no arena lifetime and the
/// environment stays simple.
///
/// The slot of a signal whose view has gone is handed out again, so the id says
/// which **generation** of the slot it was made for, as a [`ScopeId`] does. One
/// that outlived its signal reads as nothing and writes nowhere, rather than
/// reaching whichever signal took the slot. The generation starts at one, which
/// leaves the room an `Option` of an id needs inside the id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SignalId {
    pub(super) index: u32,
    pub(super) generation: NonZeroU32,
}

impl SignalId {
    /// The slot this id names in the signal table.
    #[inline]
    pub(super) const fn slot(self) -> usize {
        self.index as usize
    }
}

/// A runtime value in the Dev interpreter.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `Int` (`i64`).
    Int(i64),
    /// `Float` (`f64`).
    Float(f64),
    /// `Bool`.
    Bool(bool),
    /// `Str`.
    Str(String),
    /// `List<T>`.
    List(Vec<Value>),
    /// `Map<K, V>`: each key with its value, in the order they were added.
    Map(super::collections::MapData),
    /// `Set<T>`: each item once, in the order they were added.
    Set(super::collections::SetData),
    /// A tuple of (optionally named) values, e.g. `(left: 5, bottom: 3)`.
    Tuple(Vec<(Option<Symbol>, Value)>),
    /// A name-keyed, ordered, immutable data record (RFC-0027 §6): the element
    /// type of app-state lists and the shape a controller (RFC-0028) returns.
    /// Fields keep declaration order; access is by name, equality is structural.
    Record(Vec<(Symbol, Value)>),
    /// A lambda, referenced by its AST id (not a Rust closure).
    Fn(AstId),
    /// A reactive source (`var`), referenced by its `Signal` id.
    Signal(SignalId),
    /// A computed memo (`let`/`fn`), referenced by its reactive scope id.
    Memo(ScopeId),
    /// An injected controller handle (RFC-0028 §3): a `Copy` index into the
    /// engine's `ControllerRegistry`, resolved by `inject T as x`. Read only on
    /// the logic thread, it only *schedules* async work onto the pool, never
    /// dereferences a controller off-thread.
    Controller(ControllerId),
    /// An injected design-token theme (RFC-0022). The [`SignalId`] backs the
    /// active scheme's dark flag (`Bool`): reading a token (`theme.primary`)
    /// tracks it, and `theme.dark = …` writes it, so a scheme flip drives
    /// Mark-and-Pull across every token reference. Token data itself lives on
    /// the interpreter's [`Theme`](crate::interp::theme::Theme).
    Theme(SignalId),
    /// The unit value (e.g. the result of a mutation).
    Unit,
}

impl Value {
    /// The text form of a value, the one `Text("{x}")` interpolation, `Str +
    /// scalar` and a `Text(x)` whose content is not a `Str` all use (RFC-0027
    /// §3): a number, `true` or `false`, or the string itself. A value that is
    /// not a scalar has no text form and gives an empty string. The Rust
    /// debug form (`Bool(false)`) never reaches the screen.
    #[must_use]
    pub fn to_text(&self) -> String {
        match self {
            Self::Int(n) => n.to_string(),
            Self::Float(f) => f.to_string(),
            Self::Bool(b) => b.to_string(),
            Self::Str(s) => s.clone(),
            _ => String::new(),
        }
    }

    /// [`Self::to_text`], except that a list shows its items as it is written,
    /// `[1, 2, 3]`, and a record its fields, `{ name: Ada }`: text inside is
    /// shown bare and not quoted. What an interpolation writes from edition
    /// 2027; before that a list or a record wrote nothing.
    #[must_use]
    pub fn shown(&self) -> String {
        match self {
            Self::List(items) => {
                let shown: Vec<String> = items.iter().map(Self::shown).collect();
                format!("[{}]", shown.join(", "))
            }
            Self::Record(fields) if fields.is_empty() => "{}".to_string(),
            Self::Record(fields) => {
                let shown: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k.as_str(), v.shown()))
                    .collect();
                format!("{{ {} }}", shown.join(", "))
            }
            other => other.to_text(),
        }
    }

    /// Returns the `i64` if this is an [`Value::Int`].
    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// Returns the `bool` if this is a [`Value::Bool`].
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns the elements if this is a [`Value::List`].
    #[must_use]
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(xs) => Some(xs),
            _ => None,
        }
    }

    /// Returns the elements if this is a [`Value::Tuple`].
    #[must_use]
    pub fn as_tuple(&self) -> Option<&[(Option<Symbol>, Value)]> {
        match self {
            Value::Tuple(xs) => Some(xs),
            _ => None,
        }
    }

    /// Returns the fields if this is a [`Value::Record`].
    #[must_use]
    pub fn as_record(&self) -> Option<&[(Symbol, Value)]> {
        match self {
            Value::Record(fs) => Some(fs),
            _ => None,
        }
    }
}

/// A per-`View` binding environment, optionally linked to its enclosing View's
/// environment for `inject` resolution.
///
/// The `'p` lifetime is the parent chain: a child `Env` borrows its parent for
/// as long as it lives, which is sound because an ancestor View is fully
/// constructed (and outlives) the descendants that look up through it.
#[derive(Debug, Default)]
pub struct Env<'p> {
    /// Ordinary bindings (`var`/`let`/`fn`/params) and the scopes put back, in
    /// push order; shadowing is resolved by reverse scan.
    entries: Vec<Entry>,
    /// Ambient values provided to descendants, keyed by their type name, the
    /// provider side of `inject` (React-Context).
    ambient: Vec<(Symbol, Value)>,
    /// The enclosing View's environment, if any.
    parent: Option<&'p Env<'p>>,
    /// The bindings a callback body was written among, searched after
    /// `entries` while the body is being lowered (see [`Env::enter_closure`]).
    base: Option<Captured>,
    /// The scopes taken here that still hold, the longest last: what is taken
    /// again at the same place is the same one.
    taken: RefCell<Vec<Taken>>,
    /// What every view instance starts over, made once.
    bottom: Option<Captured>,
}

/// The bindings visible at one place, kept once however many elements,
/// callbacks and kept actions were written there: what was bound last, what
/// the scope around it holds, and what is found in neither.
#[derive(Debug, Default)]
pub struct Scope {
    own: Box<[(Symbol, Value)]>,
    under: Option<Captured>,
    /// What was in sight beneath the scope last put back and is not part of
    /// it: a name bound after that scope was taken.
    beyond: Option<Captured>,
    /// Nothing beneath is in sight: a view sees what it declares, and none of
    /// the names of whoever calls it.
    closed: bool,
}

/// A [`Scope`] and a share in it.
pub type Captured = Arc<Scope>;

/// Fewer bindings than this are copied into the scope made over them rather
/// than linked to, so a run of small additions does not become a long chain.
const LINK_MIN: usize = 8;

impl Scope {
    /// A scope that adds `own` to `under`.
    #[must_use]
    pub fn over(under: Captured, own: Box<[(Symbol, Value)]>) -> Self {
        Self {
            own,
            closed: under.closed,
            under: Some(under),
            beyond: None,
        }
    }

    /// What `name` is bound to, by the last binding of it.
    #[must_use]
    pub fn find(&self, name: &Symbol) -> Option<&Value> {
        self.newest().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    /// Its bindings, the last bound first.
    fn newest(&self) -> Newest<'_> {
        Newest {
            own: self.own.iter().rev(),
            next: self.under.as_deref(),
            later: SmallVec::from_iter(self.beyond.as_deref()),
        }
    }

    /// Whether `scope` is part of this one.
    fn has(&self, scope: &Self) -> bool {
        std::ptr::eq(self, scope)
            || [&self.under, &self.beyond]
                .into_iter()
                .flatten()
                .any(|s| s.has(scope))
    }

    /// Whether both hold the same bindings, made up in the same way.
    fn made_like(&self, other: &Self) -> bool {
        let same = |a: &Option<Captured>, b: &Option<Captured>| match (a, b) {
            (Some(a), Some(b)) => a.made_like(b),
            (None, None) => true,
            _ => false,
        };
        std::ptr::eq(self, other)
            || self.own == other.own
                && same(&self.under, &other.under)
                && same(&self.beyond, &other.beyond)
    }
}

/// Whether both hold the same bindings in the same order, however they are
/// made up. Two shares in one scope are equal at a glance.
impl PartialEq for Scope {
    fn eq(&self, other: &Self) -> bool {
        self.made_like(other) || self.newest().eq(other.newest())
    }
}

/// The bindings of a [`Scope`] and of all it stands on, the last bound first.
struct Newest<'a> {
    own: std::iter::Rev<std::slice::Iter<'a, (Symbol, Value)>>,
    next: Option<&'a Scope>,
    later: SmallVec<[&'a Scope; 4]>,
}

impl<'a> Iterator for Newest<'a> {
    type Item = &'a (Symbol, Value);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(binding) = self.own.next() {
                return Some(binding);
            }
            let scope = self.next.take().or_else(|| self.later.pop())?;
            self.own = scope.own.iter().rev();
            self.next = scope.under.as_deref();
            self.later.extend(scope.beyond.as_deref());
        }
    }
}

/// One thing an [`Env`] holds, in the order it was put there.
#[derive(Debug)]
enum Entry {
    /// A name bound to a value.
    One((Symbol, Value)),
    /// Everything that was in sight where an element was written.
    All(Captured),
}

/// Everything a lowering could find in an [`Env`]: two environments with
/// equal snapshots lower the same expression to the same closures.
#[derive(Debug)]
pub struct EnvSnapshot {
    scope: Captured,
    ambient: Vec<(Symbol, Value)>,
}

/// A scope taken while the environment held `len` entries, and where the
/// ones of its own start.
#[derive(Debug)]
struct Taken {
    start: usize,
    len: usize,
    scope: Captured,
}

/// What [`Env::enter_closure`] set aside, to be handed back to
/// [`Env::leave_closure`].
#[derive(Debug)]
pub struct ClosureFrame {
    entries: Vec<Entry>,
    base: Option<Captured>,
    taken: Vec<Taken>,
}

impl<'p> Env<'p> {
    /// Creates a root environment with no parent.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a child environment linked to `parent` for `inject` resolution.
    #[must_use]
    pub fn child(parent: &'p Env<'p>) -> Self {
        Self {
            parent: Some(parent),
            ..Self::default()
        }
    }

    /// Pushes a binding. Re-pushing a name shadows the previous one (the later
    /// push wins on lookup); the environment is never truncated below a View.
    pub fn push(&mut self, name: Symbol, value: Value) {
        self.entries.push(Entry::One((name, value)));
    }

    /// Puts back everything that was in sight where `scope` was taken, until
    /// the environment is truncated below it. `None` leaves it as it is.
    pub fn restore(&mut self, scope: Option<&Captured>) {
        if let Some(scope) = scope {
            self.entries.push(Entry::All(Arc::clone(scope)));
        }
    }

    /// Looks up `name` in this View's bindings, most-recent first (shadowing).
    /// Does **not** walk the parent chain, only `inject` crosses View
    /// boundaries (RFC-0003 §6: no shared mutable state across Views).
    #[must_use]
    pub fn lookup(&self, name: &Symbol) -> Option<&Value> {
        for entry in self.entries.iter().rev() {
            match entry {
                Entry::One((k, v)) if k == name => return Some(v),
                Entry::One(_) => {}
                Entry::All(scope) => {
                    let found = scope.find(name);
                    if found.is_some() || scope.closed {
                        return found;
                    }
                }
            }
        }
        self.base.as_ref()?.find(name)
    }

    /// The names in sight, the last bound first.
    pub fn names(&self) -> impl Iterator<Item = &Symbol> {
        let closed = |entry: &Entry| matches!(entry, Entry::All(scope) if scope.closed);
        let floor = self.entries.iter().rposition(closed);
        let base = self.base.as_deref().filter(|_| floor.is_none());
        let base = base.map(Scope::newest);
        self.entries[floor.unwrap_or(0)..]
            .iter()
            .rev()
            .flat_map(|entry| {
                let (one, all) = match entry {
                    Entry::One(binding) => (Some(binding), None),
                    Entry::All(scope) => (None, Some(scope.newest())),
                };
                one.into_iter().chain(all.into_iter().flatten())
            })
            .chain(base.into_iter().flatten())
            .map(|(name, _)| name)
    }

    /// Makes `base` the only bindings in sight, until [`Env::leave_closure`]:
    /// a callback body is lowered among the names where it was written, and
    /// none of the view that runs it. Ambient values and the parent chain are
    /// left alone, `inject` is not a name.
    pub fn enter_closure(&mut self, base: Captured) -> ClosureFrame {
        ClosureFrame {
            entries: std::mem::take(&mut self.entries),
            base: self.base.replace(base),
            taken: std::mem::take(self.taken.get_mut()),
        }
    }

    /// Like [`Env::enter_closure`], for the body of a view: nothing that is
    /// bound here is in sight of it, nor of what is written in it when it is
    /// put back among other names.
    pub fn enter_view(&mut self) -> ClosureFrame {
        let bottom = Arc::clone(self.bottom.get_or_insert_with(|| {
            Arc::new(Scope {
                closed: true,
                ..Scope::default()
            })
        }));
        self.enter_closure(bottom)
    }

    /// Puts back what [`Env::enter_closure`] set aside.
    pub fn leave_closure(&mut self, frame: ClosureFrame) {
        self.entries = frame.entries;
        self.base = frame.base;
        *self.taken.get_mut() = frame.taken;
    }

    /// The first `len` of this environment's own bindings, as a callback
    /// written there captures them (the caller's frame, without the callee's
    /// parameters pushed after it).
    #[must_use]
    pub fn capture(&self, len: usize) -> Captured {
        self.take(len.min(self.entries.len()), &mut self.taken.borrow_mut())
    }

    fn take(&self, len: usize, taken: &mut Vec<Taken>) -> Captured {
        let known = |taken: &[Taken]| taken.partition_point(|t| t.len <= len);
        let last = taken[..known(taken)].last();
        if let Some(t) = last.filter(|t| t.len == len) {
            return Arc::clone(&t.scope);
        }
        let put_back = self.entries[..len]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, entry)| match entry {
                Entry::All(scope) => Some((at, scope)),
                Entry::One(_) => None,
            });
        let from = put_back.map_or(0, |(at, _)| at + 1);
        let (start, under, beyond) = match (last, put_back) {
            (Some(t), _) if t.len > from && t.len - t.start >= LINK_MIN => {
                (t.len, Some(Arc::clone(&t.scope)), None)
            }
            (Some(t), _) if t.len > from => (
                t.start,
                t.scope.under.as_ref().map(Arc::clone),
                t.scope.beyond.as_ref().map(Arc::clone),
            ),
            (_, Some((_, scope))) if scope.closed => (from, Some(Arc::clone(scope)), None),
            (_, Some((at, scope))) => {
                let beneath = self.take(at, taken);
                let beyond = (!scope.has(&beneath)).then_some(beneath);
                (from, Some(Arc::clone(scope)), beyond)
            }
            _ => (from, self.base.as_ref().map(Arc::clone), None),
        };
        let own: Box<[_]> = self.entries[start..len]
            .iter()
            .filter_map(|entry| match entry {
                Entry::One((name, value)) => Some((name.clone(), value.clone())),
                Entry::All(_) => None,
            })
            .collect();
        let scope = match under {
            Some(under) if own.is_empty() && beyond.is_none() => under,
            under => {
                let closed = under.as_ref().is_some_and(|scope| scope.closed);
                Arc::new(Scope {
                    own,
                    under,
                    beyond,
                    closed,
                })
            }
        };
        taken.insert(
            known(taken),
            Taken {
                start,
                len,
                scope: Arc::clone(&scope),
            },
        );
        scope
    }

    /// Provides an ambient `ty` value to descendant Views (the provider side of
    /// `inject`).
    pub fn provide(&mut self, ty: Symbol, value: Value) {
        self.ambient.push((ty, value));
    }

    /// Resolves `inject ty` by walking this environment and its ancestors,
    /// nearest first, returning the first ambient value provided for `ty`.
    #[must_use]
    pub fn resolve_inject(&self, ty: &Symbol) -> Option<&Value> {
        let mut env: Option<&Env> = Some(self);
        while let Some(e) = env {
            if let Some(v) = e
                .ambient
                .iter()
                .rev()
                .find(|(k, _)| k == ty)
                .map(|(_, v)| v)
            {
                return Some(v);
            }
            env = e.parent;
        }
        None
    }

    /// Like [`Env::resolve_inject`], but turns a missing ambient into a
    /// [`CompileError::UnresolvedInject`] anchored at `span` (no silent failures).
    ///
    /// # Errors
    ///
    /// Returns [`CompileError::UnresolvedInject`] if no ancestor provides `ty`.
    pub fn require_inject(&self, ty: &Symbol, span: Span) -> Result<&Value, CompileError> {
        self.resolve_inject(ty)
            .ok_or_else(|| CompileError::UnresolvedInject {
                span,
                name: ty.as_str().to_string(),
            })
    }

    /// What a lowering could find here, or `None` when this environment
    /// reaches into a parent's, which a snapshot does not follow.
    #[must_use]
    pub fn lowering_snapshot(&self) -> Option<EnvSnapshot> {
        if self.parent.is_some() {
            return None;
        }
        Some(EnvSnapshot {
            scope: self.snapshot(),
            ambient: self.ambient.clone(),
        })
    }

    /// Whether a lowering here would find exactly what `snapshot` holds.
    #[must_use]
    pub fn lowers_like(&self, snapshot: &EnvSnapshot) -> bool {
        self.parent.is_none()
            && *self.snapshot() == *snapshot.scope
            && self.ambient == snapshot.ambient
    }

    /// The number of entries currently in this environment (not counting
    /// ancestors): its bindings, and one for each scope put back.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The bindings pushed since the environment held `len` of its own, in
    /// the order they were pushed.
    pub fn since(&self, len: usize) -> impl Iterator<Item = &(Symbol, Value)> {
        self.entries.iter().skip(len).filter_map(|e| match e {
            Entry::One(binding) => Some(binding),
            Entry::All(_) => None,
        })
    }

    /// Whether this environment has no bindings of its own.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Truncates the binding list to `len`, discarding any bindings pushed
    /// after that snapshot. Used by `for`-loop lowering to restore scope
    /// boundaries.
    pub fn truncate(&mut self, len: usize) {
        self.entries.truncate(len);
        let taken = self.taken.get_mut();
        let kept = taken.partition_point(|t| t.len <= len);
        taken.truncate(kept);
    }

    /// Everything in sight here, the `EnvSnapshot` of RFC-0019 §2: taken again
    /// with nothing bound since, it is the same scope and copies nothing.
    /// A user-view instance captures this at lower time and restores it during
    /// render, so an event action lowered inside the instance body (a forwarded
    /// callback, or any param reference) resolves against the bindings that were
    /// live at instantiation, not the truncated post-instantiation env.
    #[must_use]
    pub fn snapshot(&self) -> Captured {
        self.capture(self.entries.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(s: &str) -> Symbol {
        Symbol::intern(s)
    }

    #[test]
    fn lookup_resolves_to_the_latest_shadow() {
        let mut env = Env::new();
        env.push(sym("x"), Value::Int(1));
        env.push(sym("y"), Value::Str("hi".to_string()));
        env.push(sym("x"), Value::Int(2));

        assert_eq!(env.lookup(&sym("x")), Some(&Value::Int(2)));
        assert_eq!(env.lookup(&sym("y")), Some(&Value::Str("hi".to_string())));
        assert_eq!(env.len(), 3);
    }

    #[test]
    fn lookup_missing_is_none() {
        let env = Env::new();
        assert!(env.is_empty());
        assert_eq!(env.lookup(&sym("nope")), None);
    }

    #[test]
    fn lookup_does_not_cross_view_boundaries() {
        let mut parent = Env::new();
        parent.push(sym("secret"), Value::Int(7));
        let child = Env::child(&parent);
        // A plain binding in the parent View is NOT visible to the child View.
        assert_eq!(child.lookup(&sym("secret")), None);
    }

    #[test]
    fn inject_finds_an_ancestor_value() {
        let mut grandparent = Env::new();
        grandparent.provide(sym("AppEnvironment"), Value::Str("theme".to_string()));
        let parent = Env::child(&grandparent);
        let child = Env::child(&parent);

        assert_eq!(
            child.resolve_inject(&sym("AppEnvironment")),
            Some(&Value::Str("theme".to_string()))
        );
    }

    #[test]
    fn inject_resolves_to_the_nearest_provider() {
        let mut grandparent = Env::new();
        grandparent.provide(sym("Theme"), Value::Int(1));
        let mut parent = Env::child(&grandparent);
        parent.provide(sym("Theme"), Value::Int(2));
        let child = Env::child(&parent);

        assert_eq!(child.resolve_inject(&sym("Theme")), Some(&Value::Int(2)));
    }

    #[test]
    fn missing_inject_is_unresolved_inject_error() {
        let env = Env::new();
        let err = env
            .require_inject(&sym("Missing"), Span::new(0, 7))
            .unwrap_err();
        assert!(matches!(
            err,
            CompileError::UnresolvedInject { ref name, .. } if name == "Missing"
        ));
    }

    /// The values `name` was bound to in `scope`, the last first.
    fn seen(scope: &Scope, names: &[&str]) -> Vec<Option<Value>> {
        names.iter().map(|n| scope.find(&sym(n)).cloned()).collect()
    }

    #[test]
    fn elements_written_at_one_place_share_one_scope() {
        let mut env = Env::new();
        for i in 0..12 {
            env.push(sym(&format!("v{i}")), Value::Int(i));
        }
        let first = env.snapshot();
        assert!(Arc::ptr_eq(&first, &env.snapshot()));

        // What is bound next stands on it, and it is the same one after.
        let base = env.len();
        env.push(sym("row"), Value::Int(1));
        let row = env.snapshot();
        assert!(row.has(&first));
        assert_eq!(row.own.len(), 1);
        env.truncate(base);
        assert!(Arc::ptr_eq(&first, &env.snapshot()));
        env.push(sym("row"), Value::Int(2));
        assert_ne!(*env.snapshot(), *row);
        assert_eq!(
            seen(&row, &["row", "v3"]),
            [Some(Value::Int(1)), Some(Value::Int(3))]
        );
    }

    #[test]
    fn a_scope_put_back_is_found_before_what_is_beneath_it() {
        let mut env = Env::new();
        env.push(sym("x"), Value::Int(1));
        env.push(sym("y"), Value::Int(2));
        let there = env.snapshot();
        let mut other = Env::new();
        other.push(sym("x"), Value::Int(9));
        other.push(sym("later"), Value::Int(3));
        let base = other.len();
        other.restore(Some(&there));
        assert_eq!(other.lookup(&sym("x")), Some(&Value::Int(1)));
        assert_eq!(other.lookup(&sym("later")), Some(&Value::Int(3)));

        // A callback written there keeps both, in the same order.
        other.push(sym("y"), Value::Int(5));
        let captured = other.snapshot();
        assert_eq!(
            seen(&captured, &["x", "y", "later", "none"]),
            [
                Some(Value::Int(1)),
                Some(Value::Int(5)),
                Some(Value::Int(3)),
                None
            ]
        );
        let names: Vec<&str> = other.names().map(Symbol::as_str).collect();
        assert_eq!(names, ["y", "y", "x", "later", "x"]);
        other.truncate(base);
        assert_eq!(other.lookup(&sym("x")), Some(&Value::Int(9)));
        assert_eq!(other.lookup(&sym("y")), None);
        other.restore(None);
        assert_eq!(other.len(), base);
    }

    #[test]
    fn a_view_sees_what_it_declares_and_nothing_of_its_caller() {
        let mut env = Env::new();
        env.push(sym("total"), Value::Int(9));
        let caller = env.enter_view();
        assert_eq!(env.lookup(&sym("total")), None);
        env.push(sym("own"), Value::Int(1));
        let body = env.snapshot();
        env.leave_closure(caller);
        assert_eq!(env.lookup(&sym("total")), Some(&Value::Int(9)));

        // What was written in it is drawn later, among the names of another.
        env.restore(Some(&body));
        env.push(sym("row"), Value::Int(2));
        assert_eq!(env.lookup(&sym("own")), Some(&Value::Int(1)));
        assert_eq!(env.lookup(&sym("total")), None);
        let names: Vec<&str> = env.names().map(Symbol::as_str).collect();
        assert_eq!(names, ["row", "own"]);
        let row = env.snapshot();
        assert!(row.closed);
        assert_eq!(seen(&row, &["row", "total"]), [Some(Value::Int(2)), None]);

        // Every instance starts over the same one.
        let (one, other) = (env.enter_view(), env.snapshot());
        env.leave_closure(one);
        let two = env.enter_view();
        assert!(Arc::ptr_eq(&other, &env.snapshot()));
        env.leave_closure(two);
    }

    #[test]
    fn scopes_with_the_same_bindings_are_equal_however_they_are_made_up() {
        let mut whole = Env::new();
        let mut parts = Env::new();
        for i in 0..20 {
            whole.push(sym(&format!("v{i}")), Value::Int(i));
            parts.push(sym(&format!("v{i}")), Value::Int(i));
            let _ = parts.snapshot();
        }
        assert_eq!(*whole.snapshot(), *parts.snapshot());
        let kept = whole.lowering_snapshot().unwrap();
        assert!(parts.lowers_like(&kept));
        parts.push(sym("more"), Value::Unit);
        assert!(!parts.lowers_like(&kept));
    }

    #[test]
    fn a_closure_keeps_its_own_scopes_apart() {
        let mut env = Env::new();
        env.push(sym("a"), Value::Int(1));
        let outside = env.snapshot();
        let written = Arc::new(Scope {
            own: Box::new([(sym("b"), Value::Int(2))]),
            ..Scope::default()
        });
        let frame = env.enter_closure(Arc::clone(&written));
        assert_eq!(env.lookup(&sym("a")), None);
        assert!(Arc::ptr_eq(&env.snapshot(), &written));
        env.push(sym("c"), Value::Int(3));
        assert_eq!(
            seen(&env.snapshot(), &["a", "b", "c"]),
            [None, Some(Value::Int(2)), Some(Value::Int(3))]
        );
        env.leave_closure(frame);
        assert!(Arc::ptr_eq(&env.snapshot(), &outside));
    }

    #[test]
    fn fn_and_signal_values_round_trip() {
        let mut env = Env::new();
        let count = SignalId {
            index: 0,
            generation: NonZeroU32::MIN,
        };
        env.push(sym("handler"), Value::Fn(AstId(3)));
        env.push(sym("count"), Value::Signal(count));
        assert_eq!(env.lookup(&sym("handler")), Some(&Value::Fn(AstId(3))));
        assert_eq!(env.lookup(&sym("count")), Some(&Value::Signal(count)));
    }
}
