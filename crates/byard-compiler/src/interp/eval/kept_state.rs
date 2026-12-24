//! The state of user view instances kept across a hot reload (RFC-0077 §7,
//! "Redraw on edit").
//!
//! A reactive-compatible reload keeps the root view's `var`s by name
//! ([`Interpreter::reload`]). The `var`s of the views the root calls live in
//! the instances lowering makes, which the lowering after a reload makes
//! afresh. A preview's root is the preview's one call, so all of a preview's
//! state is in such instances, and a save would reset it.
//!
//! With [`Interpreter::keep_instance_state`] on, each instance's `var`s are
//! noted under the instance's view and its place among that view's
//! instances in lowering order, and a reactive-compatible reload hands them
//! to the instances of the next lowering at the same place. A place is an
//! order, as an unkeyed `for` row's is: an instance that appears before
//! another of the same view (a `when` that turned true) shifts the ones
//! after it. Off (the default), nothing is noted and lowering pays one
//! branch per instance.

use std::collections::HashMap;

use super::Interpreter;
use crate::interp::env::SignalId;
use crate::symbol::Symbol;

/// An instance's place: its view, and how many instances of that view were
/// lowered before it in the same tree.
type Place = (Symbol, u32);

/// The instances' `var`s, as the last lowering made them and as the last
/// reload kept them.
#[derive(Debug, Default)]
pub(crate) struct KeptState {
    enabled: bool,
    /// The `var`s of the instances lowered since the tree began.
    current: HashMap<Place, Vec<(Symbol, SignalId)>>,
    /// The `var`s a reload kept, taken by the instances lowered after it.
    kept: HashMap<Place, Vec<(Symbol, SignalId)>>,
    /// How many instances of each view the tree has lowered.
    counts: HashMap<Symbol, u32>,
    /// The places of the instances that have gone since, for the next ones of
    /// their view: a branch that comes back is where it was.
    free: Vec<Place>,
    /// The instance whose declarations are being evaluated.
    open: Option<Place>,
}

impl Interpreter {
    /// Keeps the `var`s of the views the root calls across a
    /// reactive-compatible reload, as the root's are kept (see the module).
    /// What Glowjar's previews run with.
    pub fn keep_instance_state(&mut self, keep: bool) {
        self.kept_state.enabled = keep;
        if !keep {
            self.kept_state = KeptState::default();
        }
    }

    /// Starts the places of a tree being lowered from its root.
    pub(super) fn kept_begin_tree(&mut self) {
        if self.kept_state.enabled {
            self.kept_state.counts.clear();
            self.kept_state.free.clear();
            self.kept_state.current.clear();
        }
    }

    /// Opens the declarations of an instance of `view`. Returns the
    /// instance that was open, to give back to [`kept_close`](Self::kept_close).
    pub(super) fn kept_open(&mut self, view: &Symbol) -> Option<Place> {
        let state = &mut self.kept_state;
        if !state.enabled {
            return None;
        }
        let first_free = state
            .free
            .iter()
            .enumerate()
            .filter(|(_, (of, _))| of == view)
            .min_by_key(|(_, (_, nth))| *nth)
            .map(|(at, _)| at);
        let place = if let Some(at) = first_free {
            state.free.swap_remove(at)
        } else {
            let count = state.counts.entry(view.clone()).or_insert(0);
            *count += 1;
            (view.clone(), *count - 1)
        };
        state.open.replace(place)
    }

    /// Forgets the instances whose `var`s are among `gone`.
    pub(super) fn kept_forget(&mut self, gone: &[SignalId]) {
        let state = &mut self.kept_state;
        if !state.enabled || gone.is_empty() {
            return;
        }
        let (left, stay): (HashMap<_, _>, HashMap<_, _>) = std::mem::take(&mut state.current)
            .into_iter()
            .partition(|(_, vars)| vars.iter().any(|(_, sig)| gone.contains(sig)));
        state.current = stay;
        state.free.extend(left.into_keys());
    }

    /// Closes the declarations opened by [`kept_open`](Self::kept_open).
    pub(super) fn kept_close(&mut self, outer: Option<Place>) {
        if self.kept_state.enabled {
            self.kept_state.open = outer;
        }
    }

    /// The signal a reload kept for `var` `name` of the open instance, if
    /// there is one; it is taken, so only one instance gets it.
    pub(super) fn kept_take(&mut self, name: &Symbol) -> Option<SignalId> {
        let state = &mut self.kept_state;
        if !state.enabled {
            return None;
        }
        let place = state.open.as_ref()?;
        let vars = state.kept.get_mut(place)?;
        let at = vars.iter().position(|(n, _)| n == name)?;
        Some(vars.swap_remove(at).1)
    }

    /// Notes that the open instance's `var` `name` is `sig`.
    pub(super) fn kept_note(&mut self, name: &Symbol, sig: SignalId) {
        let state = &mut self.kept_state;
        if !state.enabled {
            return;
        }
        if let Some(place) = state.open.clone() {
            state
                .current
                .entry(place)
                .or_default()
                .push((name.clone(), sig));
        }
    }

    /// A reload: a reactive-compatible one keeps every instance's `var`s for
    /// the next lowering, any other forgets them.
    pub(super) fn kept_reload(&mut self, compatible: bool) {
        let state = &mut self.kept_state;
        if !state.enabled {
            return;
        }
        state.kept = if compatible {
            std::mem::take(&mut state.current)
        } else {
            HashMap::new()
        };
        state.current.clear();
    }
}
