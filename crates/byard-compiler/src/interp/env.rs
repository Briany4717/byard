//! Per-`View` binding environment and `inject` resolution (RFC-0002 §"Dev-mode
//! interpreter, values").
//!
//! [`Env`] is a flat `Vec<(Symbol, Value)>` walked in **reverse** so shadowing
//! is free. It is allocated once per `View` instance and never truncated until
//! the View's `ViewArena` drops, nothing below the `View` level introduces a
//! scope (nested elements share the View's single `Env`), so a binding pushed
//! while evaluating one element stays visible to the next.
//!
//! `inject T as name` is a runtime, React-Context-style lookup: it walks a
//! parent-pointer chain of ancestor `Env` references, returning the nearest
//! ambient value provided for `T`, or [`CompileError::UnresolvedInject`] if no
//! ancestor provides one.

use std::num::NonZeroU32;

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
    /// Ordinary bindings (`var`/`let`/`fn`/params), in push order; shadowing is
    /// resolved by reverse scan.
    bindings: Vec<(Symbol, Value)>,
    /// Ambient values provided to descendants, keyed by their type name, the
    /// provider side of `inject` (React-Context).
    ambient: Vec<(Symbol, Value)>,
    /// The enclosing View's environment, if any.
    parent: Option<&'p Env<'p>>,
    /// The bindings a callback body was written among, searched after
    /// `bindings` while the body is being lowered (see [`Env::enter_closure`]).
    base: Option<Captured>,
}

/// The bindings visible where a callback was written, shared by every
/// invocation of it.
pub type Captured = std::sync::Arc<[(Symbol, Value)]>;

/// Everything a lowering could find in an [`Env`]: two environments with
/// equal snapshots lower the same expression to the same closures.
///
/// The bindings are kept as segments shared with other snapshots: the
/// handlers of a screen are lowered among the same bindings, nested a block
/// or a `for` row deeper or shallower, so most of what one snapshot holds,
/// the next one holds too.
#[derive(Debug)]
pub struct EnvSnapshot {
    segments: Vec<Captured>,
    ambient: Vec<(Symbol, Value)>,
    base: Option<Captured>,
}

/// Binding segments shared by snapshots, each with the place in the
/// bindings it starts at.
pub type Segments = Vec<(usize, Captured)>;

/// The fewest bindings a segment is split off for; a shorter match is not
/// worth a segment of its own.
const SHARED_SEGMENT_MIN: usize = 16;

/// What [`Env::enter_closure`] set aside, to be handed back to
/// [`Env::leave_closure`].
#[derive(Debug)]
pub struct ClosureFrame {
    bindings: Vec<(Symbol, Value)>,
    base: Option<Captured>,
}

impl<'p> Env<'p> {
    /// Creates a root environment with no parent.
    #[must_use]
    pub fn new() -> Self {
        Self {
            bindings: Vec::new(),
            ambient: Vec::new(),
            parent: None,
            base: None,
        }
    }

    /// Creates a child environment linked to `parent` for `inject` resolution.
    #[must_use]
    pub fn child(parent: &'p Env<'p>) -> Self {
        Self {
            bindings: Vec::new(),
            ambient: Vec::new(),
            parent: Some(parent),
            base: None,
        }
    }

    /// Pushes a binding. Re-pushing a name shadows the previous one (the later
    /// push wins on lookup); the environment is never truncated below a View.
    pub fn push(&mut self, name: Symbol, value: Value) {
        self.bindings.push((name, value));
    }

    /// Looks up `name` in this View's bindings, most-recent first (shadowing).
    /// Does **not** walk the parent chain, only `inject` crosses View
    /// boundaries (RFC-0003 §6: no shared mutable state across Views).
    #[must_use]
    pub fn lookup(&self, name: &Symbol) -> Option<&Value> {
        self.bindings
            .iter()
            .rev()
            .chain(self.base.iter().flat_map(|b| b.iter().rev()))
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }

    /// Makes `base` the only bindings in sight, until [`Env::leave_closure`]:
    /// a callback body is lowered among the names where it was written, and
    /// none of the view that runs it. Ambient values and the parent chain are
    /// left alone, `inject` is not a name.
    pub fn enter_closure(&mut self, base: Captured) -> ClosureFrame {
        ClosureFrame {
            bindings: std::mem::take(&mut self.bindings),
            base: self.base.replace(base),
        }
    }

    /// Puts back what [`Env::enter_closure`] set aside.
    pub fn leave_closure(&mut self, frame: ClosureFrame) {
        self.bindings = frame.bindings;
        self.base = frame.base;
    }

    /// The first `len` of this environment's own bindings, as a callback
    /// written there captures them (the caller's frame, without the callee's
    /// parameters pushed after it).
    #[must_use]
    pub fn capture(&self, len: usize) -> Captured {
        self.base
            .iter()
            .flat_map(|b| b.iter())
            .chain(self.bindings[..len.min(self.bindings.len())].iter())
            .cloned()
            .collect()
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
    ///
    /// The bindings are taken from the front, a segment of `shared` at a
    /// time: the longest one that starts at this place and matches them
    /// whole. When one matches only part of the way, that part becomes a
    /// segment of its own, and what follows a new one.
    #[must_use]
    pub fn lowering_snapshot(&self, shared: &mut Segments) -> Option<EnvSnapshot> {
        if self.parent.is_some() {
            return None;
        }
        let mut segments = Vec::new();
        let mut at = 0;
        while at < self.bindings.len() {
            let rest = &self.bindings[at..];
            let common = |seg: &Captured| seg.iter().zip(rest).take_while(|(a, b)| a == b).count();
            let here = shared
                .iter()
                .filter(|(start, _)| *start == at)
                .map(|(_, seg)| seg);
            let (mut whole, mut part): (Option<&Captured>, usize) = (None, 0);
            for seg in here {
                let matched = common(seg);
                if matched == seg.len() && whole.is_none_or(|w| w.len() < seg.len()) {
                    whole = Some(seg);
                }
                part = part.max(matched);
            }
            let segment = if let Some(seg) = whole {
                std::sync::Arc::clone(seg)
            } else {
                let len = if part >= SHARED_SEGMENT_MIN {
                    part
                } else {
                    rest.len()
                };
                let made: Captured = rest[..len].iter().cloned().collect();
                shared.push((at, std::sync::Arc::clone(&made)));
                made
            };
            at += segment.len();
            segments.push(segment);
        }
        Some(EnvSnapshot {
            segments,
            ambient: self.ambient.clone(),
            base: self.base.clone(),
        })
    }

    /// Whether a lowering here would find exactly what `snapshot` holds.
    ///
    /// The newest bindings are compared first: a `for` row or an inlined
    /// parameter is pushed last, and it is what differs most often.
    #[must_use]
    pub fn lowers_like(&self, snapshot: &EnvSnapshot) -> bool {
        let len: usize = snapshot.segments.iter().map(|seg| seg.len()).sum();
        let held = snapshot
            .segments
            .iter()
            .rev()
            .flat_map(|seg| seg.iter().rev());
        self.parent.is_none()
            && self.bindings.len() == len
            && self.bindings.iter().rev().eq(held)
            && self.ambient == snapshot.ambient
            && match (&self.base, &snapshot.base) {
                (None, None) => true,
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
                _ => false,
            }
    }

    /// The number of bindings currently in this environment (not counting
    /// ancestors).
    #[must_use]
    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    /// The bindings pushed since the environment held `len` of its own, in
    /// the order they were pushed.
    #[must_use]
    pub fn since(&self, len: usize) -> &[(Symbol, Value)] {
        self.bindings.get(len..).unwrap_or(&[])
    }

    /// Whether this environment has no bindings of its own.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// Truncates the binding list to `len`, discarding any bindings pushed
    /// after that snapshot. Used by `for`-loop lowering to restore scope
    /// boundaries.
    pub fn truncate(&mut self, len: usize) {
        self.bindings.truncate(len);
    }

    /// A cheap clone of this environment's own bindings (not ancestors), the
    /// `EnvSnapshot` of RFC-0019 §2. Every [`Value`] is an id (`SignalId`/
    /// `ScopeId`/`AstId`) or a small scalar, so the clone is shallow and `Send`.
    /// A user-view instance captures this at lower time and restores it during
    /// render, so an event action lowered inside the instance body (a forwarded
    /// callback, or any param reference) resolves against the bindings that were
    /// live at instantiation, not the truncated post-instantiation env.
    #[must_use]
    pub fn snapshot(&self) -> Vec<(Symbol, Value)> {
        self.base
            .iter()
            .flat_map(|b| b.iter())
            .chain(self.bindings.iter())
            .cloned()
            .collect()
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
